# 1b-container-robustness: malicious-input audit of the ZIP / DEFLATE / XML / IWA readers

Scope: `src/io/zip`, `src/io/deflate/inflate.rs`, `src/io/xml/{reader,tree}.rs`,
`src/io/{docx,xlsx,odt,ods,epub}/reader.rs`, `src/io/html/reader.rs` (as used by EPUB),
`src/io/{iwa,snappy,protobuf}`, `src/io/pages/{package,document}.rs`, and the converters
that sit directly on them.

Paths below: `A` = the scratchpad `audit` directory,
`W` = `A/work/1b-container-robustness`, repro inputs are in `W/repro/`.
Every repro command has the form

    A/bin/guard.py --secs 30 --mb 2048 -- A/bin/sublime convert W/repro/<file> W/out/x.<ext>

and every finding below was re-run against the prebuilt `A/bin/sublime`
(results in `W/repro_results.json`). Generators are in `W/gen/` (`lib.py`,
`rawzip.py`, `iwa.py`, `t*.py`, `mkrepro.py`).

Method: code reading first, then ~90 hand-built adversarial inputs per
format, then mutation fuzzing through an in-process harness
(`W/harness`, built against a *copy* of the source in `W/srccopy`; the repo
itself was not touched). After the first shallow bugs kept masking everything
else, the copy was patched for them (the fixes suggested below) and fuzzing was
repeated: about 95k mutated documents (XML-level mutation of DOCX/XLSX/ODT/ODS/EPUB,
protobuf-level mutation of Pages/Numbers IWA streams, reference-cycle rewrites,
30k corrupted DEFLATE streams). Nothing in STATE.md Tech Debt or the format docs
documents any of the findings.

## 1. Summary

| severity | count |
|---|---|
| critical | 19 |
| high | 1 |
| medium | 5 |
| low | 2 |

The common themes:

1. **The pull XML reader panics on two truncated constructs** (C1). It sits
   under DOCX, XLSX, ODT, ODS and EPUB, so one bug crashes five formats.
2. **Unbounded recursion** in four independent readers (C2-C5): any nesting
   depth of ~20k elements overflows the stack.
3. **Numbers taken from the file used directly as sizes or loop counts**
   (C6-C14, C19): one attribute turns a sub-1 KB file into a multi-GB
   allocation or an endless output stream.
4. **No ceiling on decompressed size** (C16-C18).
5. No file is ever written by an archive entry name, no external entity is
   fetched or read from disk, and DEFLATE / Snappy / protobuf decoding held up
   to fuzzing (section 3).

## 2. Findings

### Critical

#### C1. XML pull reader panics on an unterminated CDATA section or an unterminated tag at end of input
- **where**: `src/io/xml/reader.rs:71-74` (CDATA) and `:82-84` (tag).
- **repro** (all `signal:SIGABRT`, 0.06 s, files of 0.6-1.4 KB):
  `xml-cdata-unterminated.docx` -> md, `xml-lt-at-eof.docx` -> md,
  `xml-tag-eof-multibyte.docx` -> md, `xml-cdata-unterminated.xlsx` -> csv,
  `xml-lt-at-eof.ods` -> csv, `xml-cdata-unterminated.odt` -> md,
  `xml-lt-at-eof.epub` -> md.
- **observed**: three distinct panics.
  (a) `<![CDATA[` with no `]]>`: `self.position += 9 + end + 3` moves the
  position past the end of the text, and the next `next()` panics at
  `reader.rs:61` ("start byte index 240 is out of bounds for string of length 237").
  (b) a lone `<` as the last byte: `unwrap_or(rest.len() - 1)` gives `end = 0`
  and `&rest[1..0]` panics ("byte range starts at 1 but ends at 0").
  (c) an unterminated tag whose last character is multi-byte (`<a` + `e-acute`):
  the same `rest.len() - 1` lands inside the character ("end byte index 3 is
  not a char boundary").
- **expected**: an error or end of events.
- **fix**: clamp the CDATA advance to `text.len()`; when no `>` is found, set
  `position = text.len()` and return `None` (or an error event) instead of
  slicing with `len - 1`. With exactly that patch in the source copy, 60k
  further XML mutations of the five formats produced no reader panic.
- Note: a truncated tag that does not hit (b)/(c) is silently accepted and the
  rest of the part dropped (see L2).

#### C2. DOCX reader: unbounded recursion (nested tables, text boxes)
- **where**: `src/io/docx/reader.rs:2186` `read_table` -> `read_row` (2309) ->
  `read_cell` (2348) -> `read_table`; and `read_paragraph`/`read_run` ->
  `read_drawing` (2398, `w:txbxContent` at 2740) / `read_pict` (3101, 3134) ->
  `read_blocks` (1108).
- **repro**: `docx-nested-tables-20000.docx` (2.9 KB),
  `docx-nested-textboxes-20000.docx`, `docx-nested-vml-textboxes-20000.docx` -> md.
- **observed**: "thread 'main' has overflowed its stack", SIGABRT. 2,000 levels
  convert; 20,000 do not.
- **fix**: carry a depth counter (`table_depth` already exists at line 312) and
  stop descending past a limit such as 64, skipping the element instead.

#### C3. ODT reader: unbounded recursion (tables, lists, sections, frames, spans, links, notes, ruby)
- **where**: `src/io/odt/reader.rs` `read_blocks` (904) / `read_block` (920) /
  `read_list` (993) / `read_table` (1735) / `read_row` (1816) for blocks;
  `read_inline` (1146) / `read_inline_element` (1167) / `read_note` (1408) /
  `read_frame` (1567) for inlines.
- **repro**: `odt-nested-{tables,lists,sections,frames,spans,links,notes,ruby}-20000.odt`
  (1.7-7 KB each) -> md. All SIGABRT with a stack overflow.
- **fix**: one depth counter on the reader, checked in `read_block` and
  `read_inline_element`.

#### C4. XML data parser (`.xml` -> JSON/YAML/TOML): unbounded recursion
- **where**: `src/io/xml/tree.rs:398` `element` <-> `:470` `content`.
- **repro**: `xml-nested-100000.xml` (700 KB of `<a>` ... `</a>`) -> json: stack
  overflow. 10,000 levels convert.
- **fix**: a depth limit with a located error ("nesting deeper than N"), or an
  explicit stack.

#### C5. Protobuf group skipping recurses once per nested group (Pages and Numbers)
- **where**: `src/io/protobuf/reader.rs:158` `skip_group` -> `read_field` (:112
  wire type 3) -> `skip_group`. Reached from `iwa::parse_objects`
  (`src/io/iwa/stream.rs:145`) for the archive info and from `Tree::decode` for
  every payload.
- **repro**: `iwa-nested-groups.pages` -> md, `iwa-nested-groups.numbers` -> csv
  (a stream whose object info is 300,000 `0x0B` start-group bytes),
  `iwa-nested-groups-payload.pages` (same bytes as a message payload). All
  stack overflow in 0.07 s.
- **fix**: iWork never uses groups; either reject wire types 3/4 outright or
  skip a group iteratively with a nesting counter.

#### C6. DOCX table grid values used as loop counts: `w:gridSpan`, `w:gridBefore`
- **where**: `src/io/docx/reader.rs:3712` (`for _ in 1..span` pushes a covered
  cell per spanned column; `span` is any u32 from `w:gridSpan`, parsed at 3584)
  and `:2229` (`for _ in 0..before { row.cells.insert(0, ..) }`, `before` is any
  usize from `w:gridBefore`, parsed at 2325; the front insert makes it quadratic).
- **repro**: `docx-gridspan-4294967295.docx` (953 bytes) -> md: memcap, 2.3 GB in
  0.45 s. `docx-gridspan-60000x3000rows.docx` (1.7 KB): memcap.
  `docx-gridbefore-300000.docx` (922 bytes): timeout (no progress after 15 s).
- **fix**: clamp both to the table's grid width (or 63, Word's column limit).

#### C7. DOCX numbering: `w:lvl w:ilvl` used as a vector length
- **where**: `src/io/docx/reader.rs:3411-3418` (`while numbering.levels.len() <=
  level_index { push }`), and `read_level` (:3500) loops `1..=index` formatting
  a string per step.
- **repro**: `docx-abstractnum-ilvl-300000000.docx` (1.2 KB) -> md: memcap,
  2.5 GB in 0.5 s. (The fuzzer rediscovered this independently many times.)
- **fix**: ignore levels above 8.

#### C8. DOCX chart: `c:pt idx` used as the category/value count
- **where**: `src/io/docx/reader.rs:2949` (parse), `:2977-3012`
  (`count = max idx + 1`, then `(0..count)` collected for categories and for
  every series, each step a linear `find`).
- **repro**: `docx-chart-pt-idx-3000000000.docx` -> md: memcap (2 GB in 0.8 s).
  `docx-chart-pt-idx-max.docx` (idx = 2^64-2): panic "capacity overflow".
  An idx of 300,000 turns a 15 KB file into 3.3 MB of Markdown table.
- **fix**: cap the index at the number of points actually read (or the
  `c:ptCount`, itself capped).

#### C9. XLSX: column taken from a cell reference or `<dimension>` is unbounded
- **where**: `src/io/xlsx/reader.rs:561-570` `column_index` (no limit, and the
  multiply wraps), used by `:161` `dimension_width` -> `pad` (:338) and by
  `place` (:259) / `place_style` (:320).
- **repro**: `xlsx-dimension-huge.xlsx` (`<dimension ref="A1:ZZZZZZZZZZZZZ1"/>`,
  1.5 KB) -> csv: memcap, 2 GB in 0.4 s. `xlsx-cell-column-huge.xlsx`
  (`<c r="ZZZZZZZZ1">`) -> csv: memcap.
- **fix**: clamp `column_index` to 16,383 (XFD). `A1:XFD1048576` itself is
  handled fine.

#### C10. XLSX: a `<row r="N">` gap is filled by emitting N empty rows
- **where**: `src/io/xlsx/reader.rs:167-174` (`while next_row < number { on_row(&gap) }`).
- **repro**: `xlsx-row-2147483648.xlsx` (1.5 KB) -> csv: timeout; the output
  `.part` file grows at about 200 MB/s (1.5 GB after 8 s) until the disk fills.
  `r="18446744073709551615"` behaves the same. To Numbers the same file hits the
  memory cap.
- **expected**: rows above 1,048,576 rejected or ignored.
- **fix**: clamp `number` to 1,048,576 (and consider not materialising runs of
  empty rows before the first real row at all).

#### C11. XLSX -> Numbers: cell style index used as a vector length
- **where**: `src/converters/to_numbers.rs:222-225` (`keys.resize(style + 1, None)`
  then `keys[style]`), `style` is any usize from `<c s="..">`.
- **repro**: `xlsx-style-index-max.xlsx` -> numbers: panic "index out of bounds:
  the len is 0 but the index is 18446744073709551615" (`style + 1` wraps to 0).
  A style of 10^10 instead allocates 160 GB.
- **fix**: treat a style index at or beyond the number of `cellXfs` as none.

#### C12. ODS: repeat counts are capped per axis but not as a product
- **where**: `src/io/ods/reader.rs:108-109` (`MAX_ROWS`, `MAX_COLUMNS`), `:230-237`
  (`Sheet::rows` builds a full-width row and calls `on_row` once per repeat).
- **repro**: `ods-repeat-16384x1048576.ods` (843 bytes: one row repeated
  1,048,576 times holding one cell repeated 16,384 times) -> csv: timeout with
  unbounded output; -> json: 1.4 GB and timeout; -> numbers: memcap in 2.4 s;
  md/html/pdf: memcap. That is 1.7e10 cells from one cell.
- The plain `number-columns-repeated="1000000000"` and
  `number-rows-repeated="1000000000"` cases on their own are handled well.
- **fix**: cap the cell count of a sheet (rows x width) and fail with a clear
  error past it, e.g. 50 M cells; LibreOffice's trailing "repeat to the end of
  the sheet" row is already trimmed because it is empty.

#### C13. ODT: `text:s text:c` (space count) is unbounded
- **where**: `src/io/odt/reader.rs:1202-1205` (`" ".repeat(count)`).
- **repro**: `odt-text-s-count-4e9.odt` (757 bytes) -> md: memcap, 2.3 GB in 0.45 s.
- **fix**: `.min(1024)`, as `src/io/ods/reader.rs:1112` already does.

#### C14. ODT tables: repeated rows and cells clone their content 1024 x 1024 times
- **where**: `src/io/odt/reader.rs:1784-1794` (rows) and `:1842-1873` (cells).
  Each count is capped at 1024, but the product is not and each repeat is a deep
  clone of the cell's blocks.
- **repro**: `odt-table-repeat-1024x1024.odt` (864 bytes, one cell of 20 short
  paragraphs) -> md: memcap in 1.1 s.
- **fix**: cap the table's total cell count, or repeat only empty cells.

#### C15. EPUB: a cover item with an empty `href` panics
- **where**: `src/io/epub/reader.rs:97` (`bytes.windows(name.len())` with an
  empty `name`; `resolve` returns `None` for an empty href and the item keeps
  `""` as its path at `:159`).
- **repro**: `epub-cover-empty-href.epub` (914 bytes: `<item id="cov" href=""
  media-type="image/png" properties="cover-image"/>`) -> md: panic
  "window size must be non-zero".
- **fix**: skip the cover when its file name is empty (or drop items with an
  unresolvable href).

#### C16. EPUB: every spine reference re-inflates and keeps its chapter
- **where**: `src/io/epub/reader.rs:79-87` (one `zip.read` and one retained
  `Vec<u8>` per `itemref`, with no deduplication), then each copy is parsed.
- **repro**: `epub-spine-repeat-3000.epub` (4.6 KB: one 2.4 MB chapter listed
  3,000 times) -> md: memcap in 1.9 s.
- **fix**: read each distinct path once, and cap the total text held.

#### C17. ZIP64 uncompressed size is passed straight to `Vec::with_capacity`
- **where**: `src/io/docx/reader.rs:153`, `:3208`, `:3235` and
  `src/io/xlsx/reader.rs:346` (`Vec::with_capacity(entry.uncompressed_size as usize)`).
  The size comes from the central directory's ZIP64 extra field
  (`src/io/zip/reader.rs:370-380`), so it can be any u64.
- **repro**: `zip64-usize-2e62.docx` (908 bytes) -> md: "memory allocation of
  4611686018427387904 bytes failed", SIGABRT. `zip64-usize-max.docx`: panic
  "capacity overflow".
- In the 32-bit WebAssembly build the plain 32-bit field is already enough
  (a declared size near 4 GiB cannot be reserved); not run there.
- **fix**: drop the pre-sizing (`inflate` sizes its own output from
  `min(limit, input_len * 1032)`, `src/io/deflate/inflate.rs:1062`), or clamp
  it to `compressed_size * 1032`.

#### C18. No ceiling on decompressed size: ZIP bomb and Snappy bomb
- **where**: `src/io/zip/reader.rs:244` (the only limit is the size the archive
  itself declares); `src/io/iwa/stream.rs:23` (`STREAM_LIMIT` is 2 GiB *per
  stream*, and `Package::read` holds every stream at once).
- **repro**: `zip-bomb-1g.docx` (1.0 MB, a 1 GiB `word/document.xml`) -> md:
  memcap at 2 GB (the part is inflated, then copied into a `String`, then
  parsed). `snappy-bomb.pages` (0.7 MB): 1.4-1.8 GB peak in 1-3 s before the
  stream is rejected as malformed; five 16 MB Snappy chunks of copy tags expand
  to 1.8 GB.
- **expected**: a bounded, documented refusal ("part larger than N").
- **fix**: a package-wide budget on inflated bytes (for example 1 GiB total, or
  a ratio limit such as 200:1 above a few MB), shared by `ZipArchive::read`,
  `EntryStream` and `decompress_stream`. Overlapping entries need no special
  handling once the budget counts every read.

#### C19. Pages / Numbers: table dimensions clamp to 2^20 x 2^16 and are then materialised
- **where**: `src/io/pages/document.rs:2351-2352` and `:2396-2400` (Pages tables:
  `rows x columns` cells built up front), `:3752-3753` and `:4003-4024`
  (Numbers: `vec![default; columns]` per row, a row emitted for every missing
  row up to `rows`).
- **repro**: `pages_table_dims_1Mx1M.pages` -> md: memcap in 0.3-0.5 s.
  `numbers_dims_1Mx1M.numbers` (68 KB) -> csv: timeout with a 1.2 GB `.part`
  file after 10 s; -> xlsx: 16 s then "ZIP entry over 4 GiB".
  (Both are fixtures with `number_of_rows` / `number_of_columns` set to 1,048,576.)
- **fix**: bound the cell count (rows x columns), and size the grid from the
  tiles that exist rather than from the declared counts.

### High

#### H1. RTF writer panics on a list nested deeper than nine levels
- **where**: `src/io/rtf/writer.rs:750-751` (`vec![0; 9]` counters indexed by
  `item.level`).
- **repro**: `odt-list-12-levels.odt` (766 bytes, an ordinary 12-deep
  `text:list`; ODF allows 10 levels) -> rtf: panic "index out of bounds: the len
  is 9 but the index is 9". `docx-list-ilvl-255.docx` -> rtf: same panic, index 255.
- A writer bug, listed here because both readers pass the level through
  unclamped (`src/io/odt/reader.rs:1126`, DOCX `w:ilvl` as u8). HTML/EPUB input
  clamps its depth and is not affected. The other seven writers handled level
  255 without trouble.
- **fix**: `let level = level.min(8)` in `list_label` (and the same clamp where
  the RTF list table is written), or clamp in the two readers.

### Medium

#### M1. HTML reader (EPUB chapters, `.html`) is quadratic in nesting depth
- **where**: `src/io/html/reader.rs`, the per-event scans of the open-element
  stack: `is_in` (:693), `in_pre` (:699), `in_footnotes` (:705),
  `close_to_list_for_item` (:737), `ensure_phrasing` (:810).
- **repro**: `html-nested-ul-8000.html` (144 KB) -> md: 2.9 s (4,000 levels:
  0.6 s). `epub-nested-ul-50000.epub` (2.7 KB) and
  `epub-unclosed-inline-300000.epub` (5.3 KB, `<b><i><a href>` never closed)
  -> md: timeout at 30 s. 80,000 unclosed `<a>` take 27 s.
- No stack overflow at any depth tried, which is the good part.
- **fix**: keep counters for the "am I inside X" questions, and cap the open
  stack (browsers cap nesting at 512).

#### M2. XML data parser: quadratic duplicate-attribute check
- **where**: `src/io/xml/tree.rs:446` (`find_member(element, &key)` walks the
  element's members for every attribute; `src/value/tree.rs:171`).
- **repro**: `xml-200k-attributes.xml` (2.3 MB, one element) -> json: timeout at 30 s.
- **fix**: use the `MemberIndex` already kept for children, or a small hash set
  per open tag once it has more than a handful of attributes.

#### M3. XML data parser: quadratic note de-duplication
- **where**: `src/io/xml/tree.rs:224-227` (`notes.contains(&note)` on a vector
  that grows by one per mixed-content path).
- **repro**: `xml-100k-mixed-elements.xml` (2.5 MB) -> json: 13-16 s; the same
  file without mixed content takes 0.1 s.
- **fix**: a `HashSet` beside the vector, and stop collecting after N notes.

#### M4. Unique sheet titles are found by a cubic search
- **where**: `src/io/xlsx/writer.rs:329-340` `unique_title` (linear scan with
  two `to_lowercase` allocations per comparison, repeated per candidate
  suffix); the same shape in `src/converter/mod.rs:377-385` `part_file_stem`.
- **repro**: `ods-1000-same-named-sheets.ods` (1.5 KB) -> xlsx: 6.5-13 s; 2,000
  sheets do not finish in 120 s (500: 1.7 s). Distinct names: 0.1 s.
- **fix**: a lowercase `HashSet` of taken titles and a per-base counter.

#### M5. No limit on the number of sheets; one output file per sheet
- **where**: `src/io/xlsx/reader.rs:359-398` `sheet_list` (every `<sheet>`
  element becomes a sheet even when all point at one part) and
  `src/cli/commands/batch.rs:371-460` `FileParts`.
- **repro**: `xlsx-200000-sheets.xlsx` (25 KB) -> json: timeout at 20 s;
  -> csv: 72,000 `.part` files created in 8 s before the guard stopped it;
  -> numbers: memcap.
- **fix**: cap the sheet count (Excel itself is limited by memory, but a few
  thousand is a safe ceiling) and de-duplicate sheets that share a part.

### Low

#### L1. A failed multi-part write leaves a half-filled output directory
- **where**: `src/cli/commands/batch.rs:427-460` (`move_into_place` renames part
  by part; on an error `discard` removes the remaining temporaries but not the
  files already moved).
- **repro**: an ODS with six sheets, the last named with 5,000 characters
  (`W/in/o_sheet_names_csv.ods` -> csv): exit 1 "File name too long", and
  `out/o_sheet_names_csv/` is left holding the first five CSVs.
- **fix**: truncate part stems to a safe length (200 bytes) and remove the
  directory's new files when the move fails.

#### L2. Malformed XML is accepted silently in places
- `src/io/xml/reader.rs`: an unterminated tag, comment or processing
  instruction at the end of a part ends the event stream with no error, so a
  truncated `document.xml` converts as if complete (`W/in/xt_comment.docx`,
  `xt_pi.docx`: status ok). A DOCTYPE internal subset is partly emitted as text
  (`W/in/x_doctype.docx` -> the literal `&b;&x;hello`). Harmless, but a
  "the part is truncated" warning would be more honest.
- `src/io/xml/tree.rs:688-695` and `reader.rs:179-186`: `&#0;` and other
  characters XML forbids (`&#1;`, `&#xFFFE;`) are accepted and a NUL reaches the
  output (`W/in/m_charref_0.xml` -> json: ok). Surrogates and values above
  0x10FFFF are correctly refused.

## 3. Checked and fine

ZIP structure (`W/gen/t14.py`, 35 cases, all a clean error or a correct read):
- declared uncompressed size too small / too large / 4 GiB (32-bit field);
  compressed size too small, too large, or 2^64-1 via ZIP64
- local header offset out of range, 2^64-20 via ZIP64; central directory offset
  out of range or pointing at byte 0; ZIP64 locator and directory offsets near 2^64
- entry count that lies in both directions, 2^64-1 entries declared via ZIP64
  (the vector is pre-sized to at most 65,536 and the loop stops at the first bad
  signature); 65,534 and 70,000 real entries
- local header that disagrees with the central directory (60,000-byte name),
  stored-versus-deflated mismatch, bad CRC, encrypted flag, unknown method,
  truncated extra field, archive comment containing a fake end record, 5 KB of
  prefix junk
- entry names with `../`, absolute paths, NUL bytes, invalid UTF-8, empty name,
  duplicate names. **Nothing is written by entry name**: the only files created
  are the output, its `.part` temporaries, and one file per sheet whose stem
  goes through `part_file_stem` (`src/converter/mod.rs:362`), which replaces
  path separators and control characters and trims dots (`../../../x`, `/abs`,
  `..`, `CON` became `_.._.._x.csv`, `_abs.csv`, `Part 3.csv`, `CON.csv`).
- Arithmetic on offsets is wrap-safe in the release build because every read
  goes through `slice()` with `checked_add`.

DEFLATE (`W/gen/fuzzdef.py`): 30,000 corrupted streams through both the one-shot
`inflate` (DOCX parts) and the streaming `EntryStream` (ODS `content.xml`): bit
flips, truncation, random tails, inserted and deleted bytes, random headers of
every block type, stored blocks with wrong LEN/NLEN, non-final streams repeated,
lying sizes. No panic, hang or over-allocation. By reading: over-subscribed
Huffman tables are refused, incomplete ones decode, distances beyond the output
are refused in both the fast and careful paths, an endless stream ends as
`Truncated`.

XML:
- No entity is ever expanded beyond the five predefined ones and numeric
  references: billion-laughs and `SYSTEM "file:///etc/passwd"` end as "undefined
  entity" (tree parser) or literal text (pull reader). Nothing in `src/` opens a
  path or URL taken from a document (checked every `fs::`/`File::` call site).
- Malformed UTF-8 in text, names and attributes; UTF-16 input; surrogate and
  out-of-range character references; over-long references; 30 MB attribute;
  10 MB element name; 20 MB comment; 500,000 processing instructions;
  unterminated comment / PI / attribute / reference / DOCTYPE; unbalanced
  DOCTYPE brackets; 300,000 distinct and 2,000,000 identical siblings.

DOCX: style `basedOn` cycles (paragraph, character, table) to eight output
formats; footnote self-reference and two-note cycles; missing footnote, comment
and relationship ids; images that are missing, point outside the package
(`../../../../etc/passwd`, `/etc/passwd`, `file://`), or point at
`document.xml`; absurd extents (1e400, NaN, negative); 20,000-deep `w:sdt`,
`w:ins`/`w:hyperlink`/`w:smartTag`, `m:f` math, `w:p`, `w:r`, `w:fldSimple`,
group shapes; 20,000 unterminated complex fields; numbering with `ilvl` 255 in a
paragraph (all writers but RTF), start 4294967295, odd `lvlText`; 17k XML
mutations after patching.

XLSX: `A1:XFD1048576` dimension, cells at XFD, row 1,048,576 to seven formats,
rows out of order / zero / negative, shared-string indices out of range,
negative and non-numeric, date serials of 1e308 / NaN / inf / negative, merged
ranges that are huge, reversed, zero-based or malformed, 300,000 merge entries,
worksheet relationship pointing outside the package, 12.5k mutations.

ODS: `number-columns-repeated` and `number-rows-repeated` of 1e9 and 2^64-1 each
on their own, zero and negative repeats, spans of 1e9, column elements repeated
2^64-1, absurd float/date/time/boolean values, 20,000-deep nested tables,
30,000-deep spans and row groups, 30-40 MB of text with no row or no body,
sheet names with path characters, 8k mutations.

ODT: style parent cycles (named and automatic, self-parent), outline level 255
and 0, missing and out-of-package images, empty hrefs, 4e9 row/column spans,
90,000 cells each spanning 4e9 rows, nested paragraphs and annotations and
tracked changes, 8k mutations.

EPUB: spine entries that are missing, outside the package, absolute, `file://`,
or are the OPF / container / mimetype themselves; missing cover; 60,000
manifest items with a reversed spine (fine in time); the NCX is never read, so
cyclic or deep NCX cannot matter; HTML `colspan`/`rowspan` of 1e9 (clamped to
1000), `ol start` extremes, bad image sizes, 100 KB entity name, 50,000-deep
`div`/`blockquote`/`table`/`span`/`p` (no stack overflow), 6k mutations.

Pages / Numbers:
- Snappy: declared length too big or over the limit, copy before the start of
  the output, truncated literal, unknown chunk type, truncated chunk, empty stream.
- Protobuf: 11-byte varint, length 2^64-1, message length 2^64-1, 60,000-deep
  nested length-delimited fields for field numbers 1-6 (falls back to raw bytes).
- Object references: every reference in an object pointed at itself, every
  reference in the package pointed at one object (40 targets per file), and
  random re-targeting, over 11 Pages and 4 Numbers fixtures (3,500 variants):
  no hang, no overflow. 7,000 protobuf-level mutations: no failure.
- Password-protected and LZFSE streams are refused or passed through as documented.

## 4. Not covered

- The WebAssembly build was not run; C17's 32-bit variant and the lower memory
  ceiling there are inferred from the code.
- PDF, RTF, Markdown, the image formats, YAML/TOML/JSON/CSV readers (other
  agents' scope). Writers were exercised only as far as reader output reaches
  them; H1 came out of that, and others like it may exist.
- `Package::read_bundle` (directory-style iWork bundles and old-format files)
  and the `Scope::Everything` path used by Pages-to-Pages rewriting.
- Numbers formulas, pivot and category layouts beyond what fixture mutation
  reaches; the IWA fuzzer mutates fixtures and cannot invent object types that
  no fixture contains.
- `src/io/ods/numfmt.rs` and `src/io/pages/format.rs` (number-format parsing)
  only through generic mutation, not targeted cases.
- DOCX embedded fonts (`read_embedded_fonts`, obfuscated font keys) and themes
  beyond mutation.
- Very large legitimate inputs (hundreds of MB) and the 4 GiB `u32` offset
  wrap in the ODS sheet store (`src/io/ods/reader.rs:300`, needs > 4 GiB of cell
  text in one sheet).
- Images repeated many times inside a document (20,000 references to one
  2000x2000 PNG in an EPUB -> pdf ran past 30 s; not separated from honest
  encoding cost).
