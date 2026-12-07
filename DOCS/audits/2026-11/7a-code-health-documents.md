# 7a-code-health-documents: code health of the document side of `src/io` and `src/document`

`A` = `<audit archive root>`
`W` = `A/work/7a-code-health-documents`, repro inputs in `W/repro/`.

Every repro is run as

    A/bin/guard.py --secs 30 --mb 2048 -- A/bin/sublime convert W/repro/<input> W/out/x.<ext>

(`W/run.sh <input> <ext>...` does exactly that and deletes the output). Below a repro is written `<input> -> <ext>`.
Source paths are relative to `~/Developer/Sublime` (HEAD `7592121`, release 1.1.0, the same source as `A/bin/sublime`).

Scope read: `src/io/{pdf,rtf,docx,odt,epub,xml,zip,markdown,html,pages,cjk,font}` and `src/document` (about 60,000 lines outside the generated `pages/schema.rs`, `cjk/tables.rs` and `pdf/tables.rs`). Reports 1a, 1b and 1d were read first; nothing below repeats them, except where a new finding shares their root cause and says so.

## 1. Summary

| Severity | Count |
|---|---|
| critical | 9 |
| high | 0 |
| medium | 3 |
| low | 2 |

Plus a static code-health inventory (section 2.4 onward: dead code, duplicates, long functions, error messages, comments, `#[allow]`), which is checked with the compiler and `git grep` but is not counted as findings.

Main points:

- **The code has almost no input-reachable `unwrap`/`expect`.** Outside tests there are no `.unwrap()` calls in scope and 7 `expect` calls that touch input (`pdf/text.rs`, `pdf/markdown.rs`, `odt/writer.rs:366`), each guarded by a check just above or by its only caller; the 15 in `pages/writer.rs` run only on the embedded template. Slicing is nearly always `get`-based. The earlier audits found the indexing panics that exist; the static pass found one new panic class (runtime format widths, C9).
- **What the fuzzers missed is amplification through the document model.** Seven of the nine criticals are a small file whose *valid* structure makes a reader or writer copy, repeat or pad content: a shared part materialised once per reference, a number from the file used as a repeat count, or a ragged table padded to a rectangle. None needs malformed bytes, so mutation fuzzing does not reach them.
- **Three shared mechanisms would close most of 1a/1b/1d and this report** (section 2.3): a table normaliser on `document::Table`, a per-conversion budget charged at `Document::push_text` and at the stream writers, and one depth guard type.
- None of the findings is documented in `DOCS/formats/*.md` or STATE.md Tech Debt.

## 2. Findings

### 2.1 Critical

**C1. A Markdown table pads every short row to the header's width: 132 KB becomes 879 MB, or exhausts memory**
- where: `src/io/markdown/inline.rs:263-281` (`table_cells` emits `column_count` cells for every row), `src/document/from_events.rs:683-687` (each row padded to the widest row with `empty_cell()`).
- repro: `md_table_autocomplete.md -> html` (3,000 header columns, then 30,000 rows of `|x|`): status ok, 879 MB written in 1.0 s. `-> docx`, `-> odt`, `-> pdf`: memcap in 0.5-1.0 s. With 20,000 columns and 50,000 rows (280 KB) the HTML output reached 9.7 GB in 12 s before I stopped looking.
- expected: output proportional to input. This is the cmark-gfm "table autocompletion" problem; cmark-gfm caps the cells it invents per table.
- fix: count auto-completed cells per table and stop padding past a cap (cmark-gfm uses 0x80000), in `table_cells`; the document builder gets the same cap from the table normaliser in 2.3.

**C2. A "Quote" paragraph's indent becomes its nesting depth: 1.2 KB exhausts memory**
- where: `src/document/markdown.rs:230-245` (`((indent / QUOTE_INDENT).round() as u32).max(1)`, then one `BlockQuote` start event per level).
- repro: `docx_quote_indent_max.docx -> md` (one paragraph in a style named `Quote` with `<w:ind w:left="900000000000"/>`): memcap in 0.45 s; `-> html`: memcap in 7 s. With `w:left="2000000000"` (`docx_quote_indent_huge.docx`): 73 MB of HTML and 2.8 million nested quotes from one paragraph.
- expected: a quote depth bounded by a small number.
- fix: clamp `wanted_depth` (for example to 8). Every Document-to-events conversion goes through this function, so docx, odt, rtf and pages inputs are all covered by the one clamp.

**C3. A list's start number is formatted without a bound: 1.3 KB becomes 3.2 GB (letters) or 6.3 GB (roman)**
- where: `src/document/mod.rs:339-378` (`NumberKind::format`: letters are `letter.repeat(index / 26 + 1)`, roman pushes one `m` per thousand), called per item from `src/io/rtf/writer.rs:740-776` (`list_label`) and `src/io/pages/writer.rs:4744-4759`.
- repro: `docx_list_letter_start_max.docx -> rtf` (`lowerLetter`, `<w:start w:val="4294967295"/>`, 40 items): 3.2 GB written in 7.4 s, 693 MB peak. `docx_list_roman_start_max.docx -> rtf` (3,000 items): 6.3 GB in 26 s. Output grows linearly with the item count until the disk fills.
- note: 1b checked "start 4294967295" with the default decimal format only.
- fix: in `NumberKind::format`, fall back to decimal above a limit, as Word does (roman above 3,999 or so, letters above 780, which is `zz...` thirty long).

**C4. An unclamped ODT column span makes the DOCX writer loop four billion times per cell**
- where: `src/io/odt/reader.rs:1834-1841` and `:1857` (`table:number-columns-spanned` kept as any `u32` in `Cell::column_span`; `resolve_merges` clamps the covered cells but not the stored span), `src/io/docx/writer.rs:523-524` (`(column..column + span).map(column_width).sum()`).
- repro: `odt_colspan_max_200cells.odt -> docx` (1 KB; 200 one-cell rows, each spanning 4,294,967,295 columns): timeout at 30 s. The same file to rtf, html, md, pdf, epub, pages and txt finishes in 0.06 s.
- note: 1b tested 4e9 spans to other writers and found them fine; the DOCX writer is the one that iterates the span.
- fix: clamp spans to the row's remaining columns where the table is built (the normaliser in 2.3), and have the writer `take` from `table.columns` instead of iterating a range.

**C5. DOCX: every section re-reads and re-parses the header parts it refers to**
- where: `src/io/docx/reader.rs:969-1019` (`finish_section`: `part_text` inflates the part and `read_blocks` parses it for each `w:headerReference` of each section, with no cache).
- repro: `docx_sections_shared_header.docx -> md` (5.8 KB; 5,000 sections, each referring to one header of 20,000 paragraphs): memcap in 1.7 s. The Markdown output does not even contain headers.
- same root cause as 1b C16 (EPUB spine); not found there because it needs a second part.
- fix: cache parsed header and footer blocks by part name and share them (`Rc<[Block]>` in `PageVariants`, see 2.3).

**C6. RTF: a section without headers gets a deep copy of the previous section's**
- where: `src/io/rtf/reader.rs:2845-2856` (`current.headers = previous.headers.clone()` per section; also `:2800-2801`).
- repro: `rtf_header_sections.rtf -> md` (252 KB; a 30,000-paragraph `\header`, then 6,000 `\sect`): memcap in 0.6 s.
- the same shape, by reading only: `src/io/pages/document.rs:842-843` and `:1269` (Pages sections inheriting headers).
- fix: as C5, share the blocks instead of cloning them.

**C7. ODT: a tracked deletion is copied in full at every `text:change` mark**
- where: `src/io/odt/reader.rs:1268-1281` (`for run in runs.clone()` per mark).
- repro: `odt_change_repeat.odt -> md` and `-> docx` (6 KB; one deletion of 30,000 spans, referred to by 30,000 `text:change` elements): memcap in 0.56 s.
- fix: place a deletion's runs once (the first mark), or charge the copies to a run budget.

**C8. A footnote is written out in full at every reference: 225 KB becomes 980 MB of RTF**
- where: `src/io/rtf/writer.rs:880-888`, `src/io/odt/writer.rs:640-651`, and the Pages writer's note storage (`src/io/pages/writer.rs:4484-4487`, `:264`).
- repro: `md_footnote_many_refs.md` (one 200 KB note, referred to 5,000 times) `-> rtf`: 980 MB in 1.7 s; `-> odt`: memcap in 3.2 s; `-> pages`: 1,036 MB peak. The html, docx, epub, pdf and txt writers number the note once and stay small.
- shares the writer functions of 1d C2 (self-referencing note) but is a separate cause: there the note recursed, here it is repeated.
- fix: write a note's body at its first reference only; later references repeat the mark (RTF and ODT have no shared-note form, so the body cannot be shared) or are charged to the output budget.

**C9. Pages and Numbers number formats: a width from the file reaches a runtime format width and panics**
- where: `src/io/pages/format.rs:404-433` (`base`: `format!("{:0>places$}", ...)` with `places = base_places`, any `u32`), `src/io/pages/format.rs:634` (`format!("{fraction:<decimal_zeros$}")`, `decimal_zeros` counted from the custom format string). The values are read unclamped at `src/io/pages/document.rs:4405-4438`.
- repro: `numbers_base_places_max.numbers -> csv` (79 KB; `tests/fixtures/numbers/formats.numbers` with three decimal formats turned into base-2 formats with `base_places = 4294967295`): `panicked at src/io/pages/format.rs:408:16: Formatting argument out of range`, SIGABRT. `numbers_custom_decimal_zeros_70000.numbers -> csv` (a complex custom format with 70,000 decimal zeros): the same panic at `format.rs:634:20`.
- cause: current Rust panics when a runtime width or precision exceeds 65,535. Below that limit the same fields are an allocation per cell (a 65,535-character string for each cell in the column).
- generator: `W/mkbase.py` (uses 1b's `iwa.py`).
- fix: clamp `base_places`, `decimal_places`, `min_integer_width` and `decimal_width` where the format is read (64 is more than Numbers allows), and cap the custom format string's length.

### 2.2 Medium and low

**M1. A ZIP that is not a Pages document converts "successfully" to an empty file**
- where: `src/io/pages/document.rs:551-555` (`read_document` cannot fail; a package with no document object yields an empty `Document`).
- repro: `errors/empty.pages -> md` (a ZIP holding only `foo.txt`): exit 0, a 0-byte output; `-> docx` writes a valid empty document. The same ZIP named `.docx`, `.odt` or `.epub` is refused ("has no readable ...").
- fix: fail when the package has no `Index/Document.iwa` root object.

**M2. DOCX errors print a Rust debug value and hide the real cause**
- where: `src/io/docx/reader.rs:42` (`write!(formatter, "not a Word package: {error:?}")`), `src/io/docx/reader.rs:151-156` (`read_text` discards the `ZipError` with `.ok()?`).
- repro: `errors/notzip.docx -> md` prints `not a Word package: NotZip`; `errors/badcrc.docx -> md` (corrupt deflate data in `word/document.xml`) prints `Word package has no readable document part`. ODT prints `ZIP entry "content.xml": deflate stream corrupt at byte 0: code with no symbol` for the same damage.
- fix: `{error}` instead of `{error:?}`; return the `ZipError` from `read_text` for the main part.

**M3. Container errors do not say which format was expected**
- repro: `errors/notzip.odt`, `notzip.epub`, `notzip.pages` all print only `not a ZIP archive`; DOCX says "not a Word package", RTF "not an RTF document", PDF "not a PDF".
- where: `src/io/odt/reader.rs:36`, `src/io/epub/reader.rs:34`, `src/io/pages/package.rs:41` (each passes the `ZipError` text through).
- fix: prefix as DOCX does ("not an OpenDocument text file: ...").

**L1. PDF errors carry no object number or offset**
- where: all 50 messages in `src/io/pdf/*.rs` are fixed strings (`PdfError(String)`, `src/io/pdf/mod.rs:22`), for example `PDF dictionary key is not a name`. ZIP errors name the entry and byte offset, XML errors the line and column.
- also inconsistent wording: `the PDF has no pages` (`document.rs`) and `PDF has no pages`; `bad hex string in PDF` against `PDF ends inside a hex string`.
- fix: add the object number in `Document::get` / `indirect` (`src/io/pdf/document.rs:321-340`) with one `map_err`, which covers every parse error below it.
- seen in 1a L1; listed here for the message, not the cause.

**L2. ODT section page-number restart is read and thrown away, under a comment that says it is kept**
- where: `src/io/odt/reader.rs:390-397` (`let _ = number;` under "A restart of the page numbers, kept with the master page change").
- reproduced only by reading; no test input made. Either store it in `PageSetup::page_number_start` (the DOCX and RTF readers do) or delete the branch.

### 2.3 Recurring root causes and one mechanism for each

Counting 1a, 1b, 1d and this report, the document-side criticals fall into five classes.

**(a) Table shape taken on trust (1b C6, C14, C19; 1d C1, C4, M4; this report C1, C4).** Each reader builds `document::Table` its own way and each writer re-derives the column count (`docx/writer.rs:450-456`, `odt/writer.rs:912-918`, `document/markdown.rs:705-711`, `from_events.rs:670-676`, `pdf/compose.rs:776-781`).
- mechanism: `impl Table { pub fn normalize(&mut self, limits: &TableLimits) -> Result<(), TooLarge> }` beside `pub struct Table` (`src/document/mod.rs:794`). It fixes the column count once, clamps `column_span`/`row_span` to the grid, caps padded cells and total cells (rows x columns), and makes every row rectangular.
- placement: called where each reader finishes a table: `docx/reader.rs:3748` (end of the grid builder), `odt/reader.rs:1890` (`resolve_merges`), `rtf/reader.rs:3085` (`build_table`), `from_events.rs:688`, `pages/document.rs:2437`. Writers can then drop their own width arithmetic.

**(b) A count from the file used as a size or loop bound (1a C4, C5, C6, C17; 1b C6-C13; 1d C1; this report C2, C3, C9).**
- mechanism: one helper for attribute counts, `fn count(value: Option<&str>, max: usize) -> usize`, in `src/io/xml/mod.rs`, used for `w:gridSpan`, `w:gridBefore`, `w:ilvl`, `text:c`, the repeat and span attributes, and an equivalent `View::count(name, max)` for the Pages protobuf views (`pages/document.rs:4405`). A grep for `parse::<usize>` and `parse::<u32>` in the readers then lists every site that has not been converted.
- for geometry turned into counts there is exactly one site (C2); for `NumberKind::format` clamp inside the function (C3).

**(c) Shared content materialised per reference (1a C7 contents, C12, C13, C18; 1b C14, C16; this report C5, C6, C7, C8).**
- mechanism 1: make shared block lists shared. `PageVariants` (`src/document/mod.rs:413`) holds `Option<Vec<Block>>` three times; `Option<Rc<[Block]>>` makes C5 and C6 a pointer copy, and the DOCX reader caches by part name.
- mechanism 2, for what cannot be shared: a budget. `Document::push_text` (`src/document/mod.rs:897`) is the one function all five document readers call for every run of text, and `Span` is already `u32`, so a `text_budget` check there (and a `runs_budget` charged where runs are cloned) bounds C7 and the ODT and DOCX repeat cases. On the output side the writers already flush through one buffer each (`FLUSH_THRESHOLD` in `html/writer.rs:163`, `markdown/writer.rs:103`, `text/writer.rs:67`, `rtf/writer.rs:76`); a shared `Budget` handed in by the converter and charged at each flush bounds C1, C3 and C8 at, say, a multiple of the input size plus a floor.
- the same `Budget` type is what 1a C7 and 1b C18 ask for on the decode side (`pdf/filter.rs:13`, `zip/reader.rs:244`, `iwa/stream.rs:23`), so one type in `src/io/mod.rs` serves all three.

**(d) Unbounded recursion (1a C2, C3, C15; 1b C2-C5; 1d C2, C5, C6).**
- mechanism: one `Depth` counter type (`enter()` returns a guard or `None` past the limit) in `src/io/mod.rs`, held by each reader struct and checked in the few functions every recursive cycle passes through: `docx/reader.rs:1108` (`read_blocks`), `odt/reader.rs:920` and `:1167`, `xml/tree.rs:398`, `pdf/document.rs:321` (`get`), `pdf/reader.rs:225`, `markdown/inline.rs:116`, and the note writers `rtf/writer.rs:880` and `odt/writer.rs:640`. No new cases found in this pass.

**(e) Linear scan per item (1a C13, C19, M1-M4; 1b M1-M4; 1d M2, M3).** New instances by reading, all small: `docx/reader.rs:3231` (`self.media` is a `Vec` searched per image reference), `from_events.rs:500-504` (`resolved`), `odt/reader.rs:1701` (name uniqueness loop), `document/mod.rs:923` (`intern_tabs` compares every tab set), and `rtf/reader.rs:2957-2962` (`column_at` scans the whole grid per cell, plus `vec![Cell::default(); column_count]` per row at `:3000`), which is the untraced cause of 1d M4. These need a `HashMap` each, not a shared mechanism.

### 2.4 Dead code

Method: a copy of the source with `io` and `document` made crate-private was checked with `cargo check --lib` (log: `W/deadcheck.log`, 98 warnings crate-wide), then each in-scope item was checked against `tests/`, `wasm/`, `bench/` and `src/inspect` with `git grep`.

No callers anywhere:
- `src/document/from_events.rs:946` `build_from_markdown`
- `src/document/from_events.rs:212` `dropped_html()` and `:217` `other_images()`: the flags are set (`:485`, `:560`, `:757`) and never read, so the builder's knowledge of dropped HTML and unresolved images never reaches a warning
- `src/document/mod.rs:255` `StyleTable::paragraph_named`
- `src/io/font/mod.rs:364` `Font::cff_ordering` and `src/io/font/cff.rs:366` `registry_ordering` (only caller is the former)
- `src/io/cjk/mod.rs:213` `Encoding::label`
- `src/io/html/writer.rs:107` `write_html` (re-exported at `html/mod.rs:8`)
- `src/io/pdf/compose.rs:168` `Faces::standard`
- `src/io/xml/reader.rs:45` `XmlReader::attribute`
- `src/io/rtf/lexer.rs:40` `Lexer::position`
- `src/io/pages/package.rs:94` `Entry::name`, `src/io/pages/writer/numbers.rs:82` `is_empty`
- write-only fields: `src/io/pdf/content.rs:29` `Glyph::italic` and `src/io/pdf/font.rs:46` `Font::name` (italic is detected per font and carried on every glyph, then never read; `DOCS/formats/pdf.md:169` documents that italic is not read)

Used only by tests or benches (candidates for `#[cfg(test)]` or a `dev-tools` gate):
- `src/io/zip/crc32.rs:131` `combine` (only `crc32.rs:221`)
- `src/io/xml/tree.rs:38` `parse`, `src/io/pdf/reader.rs:649` `read_pdf`, `src/io/pages/package.rs:544` `decode_stream` and `:679` `encode_stream`, `src/io/markdown/mod.rs:177` `Parser` with `new`/`new_with_options`, `src/io/markdown/writer.rs:16` `push_markdown`, `src/io/html/writer.rs:96` `push_html`, `src/document/mod.rs:1135` `paragraph_texts`
- `src/io/pages/package.rs:824` `object_type_name` is used only by `src/inspect` (feature `dev-tools`)

Unused re-exports reported by the same check in `docx/mod.rs:6`, `epub/mod.rs:8`, `odt/mod.rs:8`, `rtf/mod.rs:10`, `pdf/mod.rs:18-19`, `pages/mod.rs:14-18`, `zip/mod.rs:7` are public API for `wasm/` and tests; they are fine.

### 2.5 Duplicated helpers

Ranked by payoff; "keep" names the one to keep.

1. **JPEG frame-header scanners, three copies with different rules.** `src/io/pdf/writer.rs:844` `jpeg_info` (bounds-checked, handles fill bytes and standalone markers), `src/io/pages/writer.rs:2911` `jpeg_dimensions`, `src/io/rtf/writer.rs:1663` `pixel_size` (does not skip standalone markers, so a JPEG with restart markers before the frame is sized differently). The PNG half is duplicated too (`pages/writer.rs:2898`, `rtf/writer.rs:1664`). Keep `jpeg_info`; move it with a PNG header reader to one `image_size(bytes)` in `src/image` or `src/io/orient.rs`.
2. **Media type and extension tables, four copies that disagree.** `src/io/epub/writer.rs:1469` (no bmp or tiff), `src/io/odt/writer.rs:1985` (no webp), `src/io/docx/writer.rs` `image_content_type` (used at `:1102`), `src/document/from_events.rs:520-528` (the reverse map), and `src/io/pages/writer.rs:1944` `image_extension` (magic bytes: anything not JPEG is "png"). Keep one table in `src/document` beside `Media`.
3. **`data:` URI parsing, two copies.** `src/document/from_events.rs:497-535` and `src/converters/to_pdf.rs:230-240`. Keep the builder's.
4. **CRC-32, two copies.** `src/io/pages/writer.rs:1897` `png_crc32` is a bit-at-a-time loop for the same polynomial as `src/io/zip/crc32.rs:204` `crc32`. Keep the ZIP one.
5. **Civil-date arithmetic.** `src/io/xlsx/writer.rs:482` `days_from_civil`, `src/io/ods/reader.rs:1241` `days_from_civil`, `src/io/xlsx/reader.rs:609` `civil_from_days`, plus the date formatters in `src/io/pages/document.rs:3323-3393` and `src/io/pages/format.rs` (`Moment`), `rtf/reader.rs:3437` and `rtf/writer.rs:1500` (`packed_date`), and two `iso_date` functions (`ods/reader.rs:1254`, `odt/reader.rs:2002`). Keep the xlsx pair as a small `io::date` module.
6. **Unit conversion.** `twips` is defined three times (`docx/writer.rs:2056`, `rtf/writer.rs:27`, `rtf/reader.rs:63` in the other direction) and `twips_to_points`/`emu_to_points` once (`docx/reader.rs:3796`). Low payoff; a `document::units` module would do.
7. **UTF-16 decoding** appears at `pdf/font.rs:1001`, `:1013`, `pdf/content.rs:413`, `font/mod.rs:560-564` and `converters/input.rs:58`; each is two lines over `char::decode_utf16`, with different handling of an odd trailing byte. Keep `pdf/font.rs:1013` `utf16` as `io::scan::utf16_be`.
8. **Table column count** is re-derived in five writers (2.3a).

XML escaping is already shared (`src/io/xml/mod.rs:13`, `:25`), with `html/writer.rs:11` a deliberate table-driven variant; the big-endian readers in `font/mod.rs:32-46` and `zip/reader.rs:401-411` are small and local. No action.

### 2.6 Functions over about 200 lines

From `W/longfn.py`. The ones worth splitting, with the seam:

| Lines | Function | Suggested split |
|---|---|---|
| 516 | `src/io/pages/writer.rs:243` `rebuild_body` | one function per storage kind (body, notes, tables, floating) |
| 513 | `src/io/docx/reader.rs:2398` `read_drawing` | `read_anchor` (placement), `read_shape_properties` (geometry, fill, line), `read_textbox`; this is also one of the two recursion entry points of 1b C2 |
| 432 | `src/io/pages/writer.rs:8336` `write_merges` | formula-owner cloning apart from the merge-region records |
| 396 | `src/io/markdown/block.rs:759` `process_line` | continuation matching, block starts, and lazy-line handling are three phases already marked by comments |
| 350 | `src/io/pages/writer.rs:9983` `write_text_boxes` | per-box build apart from registration |
| 347 | `src/io/html/reader.rs:202` `start_tag` | a table sub-handler (`:400-440`, where 1d C4 lives) and a list sub-handler |
| 335 | `src/io/pages/writer.rs:3216` `build_storage` | attribute tables apart from the text |
| 310 | `src/io/pages/writer.rs:1249` `reuse_table` | - |
| 301 | `src/io/font/cff.rs:387` `subset` | parse, mark, and write are sequential and independent |
| 272 | `src/io/odt/reader.rs:328` `read_style_list` | one arm per style family |
| 270 | `src/io/docx/reader.rs:1427` `read_run` | field handling apart from run content |
| 255 | `src/io/pages/writer.rs:7833` `clone_template_tables` | - |
| 248 | `src/io/pages/document.rs:1658` `paragraph` | - |
| 230 | `src/io/pages/writer.rs:7007` `reconcile_components` | - |
| 213 | `src/io/pages/writer.rs:11258` `build_shape_path` | - |
| 210 | `src/io/pages/writer.rs:6193` `build_tile` | - |
| 200 | `src/io/odt/reader.rs:1167` `read_inline_element` | - |

`src/io/pages/writer.rs` is 12,883 lines in one file with a test module in the middle (`:6564-6920`) and another near the end (`:11514`); splitting it by concern (styles, tables, drawings, identity/clone) would pay more than splitting any one function.

### 2.7 Comments that do not match the code

- `src/io/xml/reader.rs:43-44`: the doc comment on `attribute` describes a different function ("Text between the next start tag of `name` and its end tag, with nested elements' text concatenated"). The function is also dead (2.4).
- `src/io/odt/styles.rs:187`: "read by `paragraph_children`"; no such function exists.
- `src/io/odt/reader.rs:394-396`: "A restart of the page numbers, kept with the master page change" over `let _ = number;` (L2).
- `src/io/rtf/reader.rs:535`: "The root group is never popped" is the only thing standing between `self.groups[self.groups.len() - 1]` and a panic; it holds today (`:549` checks `len() <= 1` before `close`), but the invariant lives in a comment in another function.
- `src/io/pages/document.rs:3243-3245`: `region.row + region.rows - 1` is computed before the `region.rows == 0` guard that follows it. Release builds wrap and then return; a debug or test build panics on a zero-size merge region (`:2779-2780` can produce one from the file).

### 2.8 `#[allow(...)]` attributes

In scope there are 10, none hiding a correctness problem:
- `src/io/docx/reader.rs:12` `#![allow(clippy::while_let_on_iterator)]` is file-wide for 35 loops; the reason given (handing the reader to a nested reader mid-loop) is real. Fine.
- `src/io/rtf/lexer.rs:45` `should_implement_trait` on `next`: fine.
- `clippy::too_many_arguments` eight times: `src/io/pages/writer.rs:1248`, `:2153`, `:2298`, `:2577`, `:3215`, `:9982`, `:12563` and `src/io/pages/document.rs:1657`. These mark the same functions as the long-function list; they hide parameter sprawl (a context struct for `tree`, `package`, `next_id`, `stylesheet` would remove all seven in the writer).
- Related, and worth more attention than the attributes: bindings silenced with `let _ = x;` at `src/io/odt/reader.rs:396` (L2), `src/io/pages/writer.rs:3562` (unused `message` parameter), `:7580`, `:10034` (a `message_ref` looked up and dropped), `src/io/pdf/compose.rs:156`; and `let _ = self.read_section(...)` at `src/io/pdf/document.rs:76`, which discards the error from an `/XRefStm` section (the path of 1a C1).
- `unsafe_code = "forbid"` holds crate-wide (`Cargo.toml:31`).

## 3. Checked and fine

- **`unwrap`/`expect` inventory.** Zero `.unwrap()` outside tests in scope. `expect`: `pdf/text.rs:74`, `:90`, `:91`, `:153`, `:178` and `pdf/markdown.rs:59` each follow a check; `odt/writer.rs:366` is guaranteed by its only caller; the 15 in `pages/writer.rs:7316-8413` operate on `include_bytes!` templates only (`writer.rs:28`, `writer/numbers.rs:14`); no converter passes a user package to the writer (`Scope::Everything` has no caller outside `package.rs:217`).
- **`src/io/font` (TrueType, CFF subset).** Every table read is `get`-based; offsets are `u32` widened to `usize`; composite-glyph walking is bounded by the glyph's length; `write_sfnt` only indexes what it wrote. Fonts come from the system or `--font`.
- **`src/io/cjk`.** Lead and trail byte arithmetic cannot underflow for the ranges matched; table lookups are `get`-based; `declared` slices only at ASCII boundaries of a lossily decoded, 2 KB head. The `Utf8Reader` resynchronisation concern from 1d stands as they describe it (one character, only after an already invalid sequence).
- **`src/io/rtf/reader.rs`.** Group stack, table depth (apart from 1d C1 `\itap`, which also drives `row_def` at `:1171-1176`), list level and colour clamps, `\bin` length, picture and DIB header reads, shape path points: all bounded or `get`-based. `build_table` indexing is in range because the largest edge is always the last grid column.
- **`src/io/docx/reader.rs`** beyond 1b: font key parsing, theme font slots, `numStyleLink` resolution, VML length parsing, vertical-merge resolution, `section_widths` text search (breaks on the first unterminated element, so not quadratic).
- **Document model indexes.** Style parents are set by lookup in all four readers (`docx/reader.rs:526-548`, `odt/reader.rs:616-627`, `rtf/reader.rs:2859-2866`, `pages/document.rs:3058-3092`); footnote, media, comment and floating ids are allocated by `push`. Writers use `.get` for footnotes, list styles, media and floating objects, with three exceptions that are safe only because of that reader discipline: `epub/writer.rs:337` and `:343`, `document/mod.rs:1026-1071` (style chains), `docx/writer.rs:936`.
- **Media.** All four readers load each distinct image once (`docx/reader.rs:3229`, `odt/reader.rs:1690`, `from_events.rs:499`, `pages/document.rs:2302`).
- **Pages decimal128 text** (`pages/document.rs:712-760`): the `repeat` and runtime width are bounded by the power-of-ten window checked above them.
- **Writers against odd model values**: list level 255 (already 1b H1), ragged rows, zero columns, spans past the grid in the odt, pages, markdown and text writers (all use `get`, `take` or `min`).
- **HTML list `start`** is clamped by the HTML reader; `ol_letter_start.html` and `ol_roman_start.html` to txt, md, docx, rtf and pages are fine.
- **A wide table cell** (`md_table_widecell.md -> txt`, one 200,000-character cell and 20,000 rows) does not pad every row: 432 KB out.
- **Error paths**: `errors/notzip.*`, `errors/empty.{docx,odt,epub}`, `errors/badcrc.odt` give a clean exit 1.

## 4. Not covered

- **Static hazards I could not or did not reproduce** (not counted above):
  - `src/io/pages/format.rs:650-683`: `min_integer_width` (any `u32`) is a loop bound and a `Vec<char>` length; and `:857-859` repeats `?` that many times for the Excel code. My crafted file (`numbers_custom_integer_width_max.numbers`) did not reach it, so it is unconfirmed; the C9 clamp covers it.
  - `src/io/rtf/reader.rs:2937-2941`: `last + 1` and `last += 1440` on `i32` cell edges wrap in release; `:3030` `end - origin` can then underflow into a huge `column_span`. Debug builds would panic. Not driven to a release failure.
  - `src/io/pages/document.rs:2416` and `:3996`: `tileid * tile_size` wraps in release.
  - On the 32-bit WebAssembly build, `offset + length` sums of two `u32` values (`font/mod.rs:259`, `:327`, `zip/reader.rs`) can wrap; all are followed by `get`, so the result is `None`, by reading only.
- The WebAssembly build was not run.
- `src/io/markdown/{block,inline,scan}.rs` and `src/io/html/reader.rs` have the densest indexing in scope (about 400 sites). 1d fuzzed them without a panic; I did not re-read them line by line.
- `src/io/pages/writer.rs` beyond its table, list, footnote and identity code; `src/io/pages/types.rs`, `json.rs`; `src/io/font/cff.rs` charstring handling; `src/io/pdf/compose.rs` layout and `pdf/writer.rs` beyond `jpeg_info`.
- `src/io/ods/numfmt.rs:1885` and `:2113` also use runtime format widths (the C9 pattern); they look bounded by small integer types, but that file belongs to 7b.
- Dead code was checked for functions, methods and fields the compiler reports; unused enum variants and `pub` fields that are written and read only by tests were not chased.
- The cargo check target (`A/target-7a-code-health-documents`, check artifacts only) and `W/deadcheck/` (a source copy) are left in place; they are small and can be deleted.
