# 1d-text-robustness: malicious-input audit of the text and data readers

`A` is the audit directory; `W` is `A/work/1d-text-robustness`. Every repro input is in `W/repro/`.
Every repro command has this form (release binary, through the guard):

    A/bin/guard.py --secs 30 --mb 2048 -- A/bin/sublime convert -q W/repro/<input> <output>

Below, a repro is written as `<input> -> <ext>`. Source paths are relative to `~/Developer/Sublime`.
Generators are `W/c1_depth.py` to `W/c7_html.py`, `W/t_scale.py` and `W/thresh.py`, run by `W/run.py`; logs are `W/log*.txt`.

## 1. Summary

About 1,150 crafted conversions were run across RTF, CSV/TSV, JSON/JSONL, YAML, TOML, XML, Markdown, HTML, plain text, the Japanese decoders and the CLI.

| Severity | Count |
|---|---|
| critical | 7 |
| high | 1 |
| medium | 8 |
| low | 5 |

- **Crashes and memory blowups come from four gaps.** No parser or tree writer has a nesting-depth limit, the RTF `\itap` value is unclamped, YAML aliases and HTML cell spans expand without a budget, and each CSV header column reserves 64 KB.
- **The smallest crashing inputs are tiny.** A 21-byte Markdown file aborts the RTF and ODT writers; a 24-byte RTF file aborts or exhausts memory in every RTF conversion.
- **No release-build panic message was seen.** Every abort was a stack overflow (`SIGABRT`); the rest were memory caps or timeouts. Random RTF control-word soup (150 files) and every control word with extreme parameters produced no failure other than `\itap`.
- **Stack-overflow sites are from code reading, not a backtrace.** The release binary is stripped and `lldb` hung on this machine, so the file:line references for the overflows name the recursive functions I read, not captured frames.
- **Lexers, tokenizers, string escapes, buffer-boundary handling and CLI file safety held up.**

## 2. Findings

### C1 (critical). RTF `\itapN` is unclamped: 24 bytes exhaust memory or overflow the stack

- **Where:** `src/io/rtf/reader.rs:1800-1801` (`para.depth = value.max(0) as usize`), `src/io/rtf/reader.rs:2889-2893` (`ensure_tables` pushes one `TableBuilder` per level).
- **Repro:** `itap_memory.rtf -> md` (`{\rtf1 \itap2147483647 x\par}`) and `itap_depth.rtf -> md` (`\itap70000`).
- **Observed:** `itap_memory.rtf` hits the 2 GB cap in 0.4 s. `itap_depth.rtf` aborts with a stack overflow. The overflow threshold is about `\itap65631` for md and html output and about `\itap13752` for docx. `tbl_itap.rtf` (197 bytes) hits the cap for md, html, docx and txt.
- **Expected:** a bounded table depth.
- **Fix:** clamp `\itap` to a small maximum (Word nests far fewer than 64 levels) where it is read, so both the allocation and the recursive table rendering stay bounded.
- **Disproof attempt:** bisected all 400-odd control words the reader knows at five extreme values; only `itap` fails.

### C2 (critical). A footnote that references itself overflows the stack in the RTF and ODT writers

- **Where:** `src/io/rtf/writer.rs:880-888` (`footnote` renders the note's blocks, which contain the same `Inline::Footnote`), `src/io/odt/writer.rs:640-650` (same shape).
- **Repro:** `fn_self_min.md -> rtf` and `fn_self_min.md -> odt`. The input is 21 bytes: `[^a]: x [^a]`, a blank line, `[^a]`.
- **Observed:** `SIGABRT`, stack overflow, in 0.06 s. Two notes that reference each other (`fn_self.md`) do the same.
- **Expected:** output, as html, docx, pdf, epub, pages and txt already produce for the same file.
- **Fix:** track the notes being written and emit only the reference mark (or nothing) when a note is re-entered. The same guard belongs in any other writer that inlines note bodies.

### C3 (critical). YAML alias expansion has no budget: 350 bytes exceed 2 GB

- **Where:** `src/io/yaml/reader.rs:1040-1066` (`alias` calls `copy_subtree` eagerly, line 1063), `src/io/yaml/reader.rs:786-810` (`resolve_merges` copies too), `src/value/tree.rs:219-241`.
- **Repro:** `yaml_laughs.yaml -> json` (nine levels of nine aliases).
- **Observed:** memory cap (2 GB) in 0.6 s. Related shapes from the same cause:
  - a chain of 100,000 `aN: &aN [*aN-1]` lines (2.5 MB) also hits the cap;
  - 3,000 chained `<<` merges (106 KB) take 11.8 s and write 51 MB;
  - one 10 KB anchor aliased 200,000 times writes 2 GB of JSON, though that case streams and stays at 35 MB.
- **Expected:** an error once expansion passes a limit.
- **Documented in part:** `DOCS/formats/yaml.md:72` says aliases cost a copy each. It does not mention that the cost is exponential in nesting.
- **Fix:** count the nodes copied by aliases and merges and fail past a budget (for example a multiple of the input size, or a fixed node cap).
- **Handled well:** recursive aliases (`a: &a [*a]`) are refused as an unknown anchor.

### C4 (critical). HTML `colspan`/`rowspan` filler cells have no total budget: 45 KB exceed 2 GB

- **Where:** `src/io/html/reader.rs:414-432` (each span is clamped to 1000, the table's total width and filler count are not), with `fill_spanned`.
- **Repro:** `html_span_bomb.html -> md` (1,000 rows of `<tr><td colspan=1000 rowspan=1000>`).
- **Observed:** memory cap in 0.3 s for md, txt, docx, rtf, pdf and odt. A single cell with `colspan=100000` (68 bytes) is clamped and fine, but still writes a 206 KB RTF.
- **Expected:** a bounded table.
- **Fix:** cap the table's column count and the total filler cells per table, and drop spans past the cap with a reported loss.

### C5 (critical). No nesting-depth limit in the JSON, JSONL, YAML, TOML and XML readers and tree writers

- **Where (recursive functions, by code reading):**
  - JSON: `src/io/json/value.rs:32-100` (`push_value`/`push_array`/`push_object`), `src/io/json/copy.rs:11-63` (`copy_value`), `src/io/json/from_tree.rs:57` (`walk`).
  - YAML: `src/io/yaml/reader.rs:475`, `:516`, `:661`, `:688`, `:1459`, `:1506`, `:1554`; `src/io/yaml/writer.rs:27-63`.
  - TOML: `src/io/toml/reader.rs:442-537` (`value`/`array`/`inline_table`); `src/io/toml/writer.rs:17`, `:110`.
  - XML: `src/io/xml/tree.rs:398-509` (`element`/`content`); `src/io/xml/writer.rs:74`.
- **Observed:** `SIGABRT`, stack overflow, on the 8 MB main-thread stack. Thresholds were measured by bisection:

| Repro | Shape | Crashes at depth | Input size |
|---|---|---|---|
| `deep_array.json -> yaml` | `[[[...` | ~32,900 | 66 KB |
| `deep_array.json -> jsonl`, `deep_array.jsonl -> json` | `[[[...` | ~59,400 | 119 KB |
| `deep_flow.yaml -> json` | `[[[...` | ~11,800 | 24 KB |
| `deep_dash.yaml -> json` | `- - - ...` | ~24,300 | 49 KB |
| `deep_qkey.yaml -> json` | `? ? ? ...` | ~18,100 | 36 KB |
| `deep_array.toml -> json` | `a = [[[...` | ~37,600 | 75 KB |
| `deep_inline.toml -> json` | `{a = {a = ...` | ~28,200 | 169 KB |
| `deep_dotted.toml -> json` | `a.a.a... = 1` | ~37,600 | 75 KB |
| `deep.xml -> json` | `<a><a>...` | ~16,500 | 115 KB |

- **Expected:** an error such as "nested too deeply".
- **Fix:** add a depth counter to each recursive reader (a limit around 128 to 1,000) that returns a `Malformed` error, or make the walks iterative. The tree writers need the same guard only if the readers stay unlimited.
- **Note:** the browser build's stack is much smaller, so thresholds there will be lower. I did not measure the wasm build.
- **Handled well:** JSON to CSV and JSON to Markdown stream with an iterative `skip_value` and survive 100,000 levels. An unclosed `[` x 5,000,000 fails cleanly on those paths.

### C6 (critical). Markdown deep nesting overflows the stack: 31 KB

- **Where (by code reading):** `src/io/markdown/inline.rs:116-126` (`block_children`/`block`), `src/io/markdown/inline.rs:1385-1393` (`emit_children`/`emit_node`).
- **Repro and thresholds:**
  - `deep_quote.md -> html`: `>` repeated; crashes from ~31,300 (31 KB). Same threshold for docx, pdf and rtf output.
  - `deep_list.md -> html`: `- ` repeated on one line; crashes from ~15,600 (31 KB), after 1.5 s.
  - `deep_emphasis.md -> html`: `*a ` x n then ` b*` x n; crashes from ~52,500 (315 KB), after 5.7 s.
- **Expected:** output or a clean error.
- **Fix:** cap container nesting in the block parser (text past the cap stays paragraph content, as cmark does) and cap or iterate the inline emit.

### C7 (critical). CSV to JSON reserves 64 KB per header column

- **Where:** `src/io/json/writer.rs:68-75`. `prepare_key` builds a scratch `JsonWriter::new`, whose buffer is `Vec::with_capacity(FLUSH_THRESHOLD)` (64 KB), and keeps that buffer as the `PreparedKey`. Callers: `src/converters/csv_to_json.rs:83-86`, `src/io/markdown/events_json.rs:57`.
- **Repro and observed peak memory:**
  - `csv_many_cols_40k.csv -> json` (40 KB of commas): 469 MB.
  - `csv_dup_hdr.csv -> json` (400 KB, 100,000 columns): 1,571 MB.
  - `md_table_cols.md -> json` (600 KB): 1,479 MB.
  - 3 MB of commas (CSV or tabs in TSV): 2 GB cap in 0.4 s.
- **Expected:** memory proportional to the header's size. `DOCS/formats/csv.md:3` claims constant memory.
- **Fix:** have `prepare_key` escape into a small `Vec` (or `shrink_to_fit` the result).

### H1 (high). Integers past i64 and long decimals are silently rounded on paths declared lossless

- **Where:** `src/io/json/value.rs:104-116` (`number_scalar` falls back to `f64`); `resolve_plain` in `src/io/yaml/reader.rs:1579` does the same for YAML.
- **Repro:** `json_bigint.json -> yaml` and `yaml_bigint.yaml -> json` (without `-q` to see there is no warning).
- **Observed:** `{"id":18446744073709551615,"price":12345678901234567.89}` becomes `id: 18446744073709552000.0` and `price: 12345678901234568.0`, exit 0, no loss reported. JSON to XML writes `1.2345678901234568e29` for a 30-digit integer. `1e999` becomes `.inf`.
- **Expected:** the digits as written, or a reported loss. `DOCS/CONVERSIONS.md:90` lists json-to-yaml as lossless, and json-to-xml says numbers become text.
- **Documented in part:** the TOML path's note says integers beyond 64 bits become floats. A u64 value is within 64 bits and is still rounded.
- **Fix:** keep a number that does not round-trip through `i64`/`f64` as its source text (the tokenizer already has it verbatim) and write that; failing that, report a loss.
- **Handled well:** JSON to JSONL and JSON to CSV pass number text through unchanged; XML to JSON keeps numbers as strings.

### M1 (medium). Markdown reader is quadratic on several shapes

- **Where:** `src/io/markdown/block.rs:696-733`: `resolve_reference_definitions` re-joins the whole remaining paragraph (`join_lines`, line 708) for each definition it consumes. The other shapes below were measured but not traced to a line.
- **Repro and timings (each doubles in size for about 4x the time):**
  - `md_refdef_lines.md -> html` (`[a]:` x 200,000, 1 MB): 11.8 s. At 2 MB: 78 s.
  - `md_refdefs.md -> html` (80,000 definitions, 1.4 MB): 9.5 s.
  - `md_footnotes.md -> html` (40,000 footnotes, 1 MB): 4.7 s.
  - `md_brackets.md -> html` (`[` x 40,000 ... `]` x 40,000, 80 KB): 5.0 s.
  - `- ` x 10,000 on one line (20 KB): 0.46 s, then the C6 overflow.
- **Fix:** parse each definition from the lines it can span instead of the joined remainder, and apply the usual cmark bracket-stack and container-depth bounds.
- **Handled well:** `*a**a***a` x 50,000, 1 MB of backticks, 1,500 backtick runs of rising length, `[`/`![` x 50,000 unclosed, 500 KB of `<`, entity and autolink floods, 100,000-column tables to HTML, and 10 MB of blank lines all finish in under a second.

### M2 (medium). HTML reader is quadratic in open-element depth

- **Where:** `src/io/html/reader.rs:699-707` (`in_pre`, `in_footnotes`), `:737-738`, `:810-816` (`ensure_phrasing`): each tag scans the whole open-element stack.
- **Repro:** `html_deep_ul.html -> md` (`<ul><li>` x 40,000, 320 KB): 24.9 s. `html_deep_a.html -> md` (400 KB): 6.6 s; at 800 KB, 25.9 s. `<div>` x 200,000 (1 MB): 14.4 s.
- **Fix:** keep counters for "inside pre / footnotes / phrasing container" updated on push and pop, and cap the stack depth.
- **Handled well:** no stack overflow at 200,000 nested blockquotes or 100,000 nested inline tags.

### M3 (medium). XML attribute duplicate check is quadratic

- **Where:** `src/io/xml/tree.rs:446` calls `Tree::find_member` (`src/value/tree.rs:171`), a linear scan, once per attribute.
- **Repro:** `xml_many_attrs.xml -> json` (200,000 distinct attributes, 2.3 MB): 61.8 s (timeout at 30 s under the guard). 100,000 attributes: 14.8 s.
- **Fix:** use the same member index the YAML and TOML readers use for big tables.

### M4 (medium). RTF reader is quadratic on cells, cell edges and nested footnotes

- **Where:** the `\cell` path at `src/io/rtf/reader.rs:1118-1138` and the `\cellx` row-definition path; not traced further.
- **Repro:**
  - `rtf_cells.rtf -> md` (`\cell` x 2,000,000, 10 MB): timeout, 907 MB. At 200,000 (1 MB): 56 s.
  - `rtf_cellx.rtf -> md` (`\cellx1` x 1,000,000, 7 MB): timeout. At 100,000 (700 KB): 1.3 s.
  - `rtf_deep_footnote.rtf -> html` (`{\footnote a` x 100,000, 1.3 MB): 33 s.
- **Fix:** cap cells per row (Word allows 63) and footnote nesting.

### M5 (medium). JSON rows with distinct keys produce quadratic output, and the Markdown path holds it in memory

- **Where:** the union-of-keys header in `src/converters/json_to_csv.rs` and the JSON to Markdown table path.
- **Repro:** `json_distinct_keys.json -> md` (30,000 objects, one distinct key each, 488 KB): 14 s and 1.1 GB peak under a 30 s limit. The same file to CSV streams (12 MB) but writes 900 MB in 7 s. The same shape as JSONL to CSV does the same.
- **Expected:** this is inherent to a rectangular table, so a cap or a warning rather than a fix to the format.
- **Fix:** refuse or warn past a column budget; stream the Markdown table.

### M6 (medium). UTF-8 BOM refused in JSON and JSONL; UTF-16 refused in JSON, CSV and XML

- **Where:** `src/io/json/tokenizer.rs` (no BOM skip), the CSV reader path in `src/converters/input.rs:108-161`, `src/io/xml/tree.rs`.
- **Repro:** `bom.json -> yaml`, `utf16.csv -> json`, `utf16.xml -> json`.
- **Observed:** `unexpected byte 0xef`; `invalid UTF-8`; `expected the root element`.
- **Expected:** `DOCS/LANGUAGES.md:3` says any UTF-8 or UTF-16 file converts. Text, Markdown, HTML, YAML and TOML do accept a UTF-8 BOM and BOM-marked UTF-16 (odd lengths and lone surrogates become U+FFFD).
- **Fix:** skip a UTF-8 BOM in the JSON tokenizer and route BOM-marked UTF-16 through the same decode the text readers use.

### M7 (medium). Japanese CSV whose first 64 KB is ASCII is refused

- **Where:** `src/converters/input.rs:108-118`: the encoding is decided from the first 64 KB only.
- **Repro:** `sjis_after_64k.csv -> json`.
- **Observed:** `line 20002, column 0: invalid UTF-8`. The file is not misread.
- **Fix:** when the sample is pure ASCII, keep sniffing at the first non-ASCII byte, or say in the error that the file may be Shift_JIS.

### M8 (medium). A FIFO or `/dev/stdin` given as a CSV input path fails with "Illegal seek"

- **Where:** `src/converters/input.rs:135-138` rewinds a `Rewindable` input that cannot seek.
- **Repro:** `cat t.csv | sublime convert /dev/stdin --from csv --to json`, or a named pipe ending `.csv`.
- **Observed:** `error: rewinding 'ff.csv': Illegal seek (os error 29)`. `-` as the input works, and a process substitution works for Markdown.
- **Fix:** fall back to the head-plus-rest chain when the rewind fails, or open non-regular files as streams.

### Low

- **L1. Missing output directory.** `convert t.csv nodir/sub/out.json` prints `No such file or directory (os error 2)` with no path. A read-only directory does the same with `Permission denied`.
- **L2. Misleading usage error.** `convert t.csv .`, `convert t.csv existing_dir.json` and `convert dir.csv o.json` all print `several inputs need --to <format>`.
- **L3. Closed stdout exits 0.** `sublime convert t.csv --to json >&-` reports success.
- **L4. No `--` separator.** `convert -- -x.csv out.json` prints `unknown flag '--'`.
- **L5. Undecodable Japanese bytes become U+FFFD silently.** Bad Shift_JIS pairs and EUC-JP JIS X 0212 characters (three bytes from 0x8F) decode to U+FFFD with exit 0 and no warning (`src/io/cjk/mod.rs:108`, which notes the missing table).

## 3. Checked and fine

- **RTF lexer and reader.** `\binN` with N of 2^31-1, negative, or 23 digits; `\ucN` huge and negative; `\'` at end of file and with bad hex; a backslash at end of file; 20 MB control words and parameters; parameters past i32; 32 MB of `\pict` hex; 300,000 fonts; 1,000,000 colours; 200,000 styles with `\sbasedon` cycles; list tables with extreme levels; 100,000 nested groups, fields and `\*` destinations; unbalanced braces; surrogate `\u` pairs; code page 932 trail bytes split across groups. All finish or fail cleanly. Four megabytes of unclosed `{\b ` use 364 MB, which is linear.
- **RTF fuzz.** Every known control word at ten extreme values in flat, group, `\*`, table and 21 destination contexts, plus 150 random soups: only `\itap` fails.
- **CSV and TSV.** A 40 MB unterminated quote (clean error, 35 MB); a 40 MB single field; 3,000,000 columns to TSV, Markdown and XLSX; ragged rows; 6,000,000 rows and 30,000,000 empty rows in 2 MB; CRLF, a doubled quote, a UTF-8 character, a four-byte emoji and a Shift_JIS pair split exactly at 8 KB, 64 KB, 128 KB and 1 MB (output verified correct); Shift_JIS with 0x5C trail bytes and quoted delimiters; EUC-JP; ISO-2022-JP including truncated escapes; Latin-1 and Windows-1252 refused, not misread.
- **Delimiter sniffing.** Semicolon, tab, pipe, mixed, quoted delimiters, a 200 KB first line, no newline in the sample, 200,000 quotes or carriage returns, and a delimiter past the sample boundary.
- **JSON and JSONL.** 100,000-digit numbers, `1e999999999`, lone and reversed surrogates, truncated and invalid escapes, raw control characters, invalid and overlong UTF-8, trailing content, 1,000,000 commas, 200,000 duplicate keys, 30 MB strings, mixed and concatenated JSONL lines. All are clean errors or correct output.
- **YAML.** Recursive and undefined aliases, alias keys, odd and unknown tags, a 5 MB tag, directives, tab indentation (refused with a line number), mixed block and flow styles, unterminated quotes and flows, bad escapes, block-scalar indicators, 500,000 documents, 9,000-level block nesting (40 MB).
- **TOML.** 57 malformed values and 37 malformed documents all return precise errors; integers past i64 are refused; 200,000 tables, 300,000 array-of-table entries, 30 MB strings.
- **XML.** 45 malformed documents; undefined, numeric and out-of-range entities; DOCTYPE entity bombs (refused: internal entities are not expanded); 5,000,000 `&`, `<`, `]` or `-`; 300,000 children; 30 MB text and attributes; Shift_JIS by declaration.
- **Markdown and HTML encodings.** UTF-8 BOM; UTF-16 LE and BE; odd-length UTF-16; lone surrogates; a BOM alone; invalid UTF-8 at the very end (error with line); Shift_JIS, EUC-JP and ISO-2022-JP sniffed correctly on realistic text, including EUC-JP with one bad byte; `charset` declarations honoured; NUL replaced with U+FFFD.
- **HTML.** 1,000,000 `<`; unclosed attributes, comments, scripts, `textarea` and CDATA; 500,000 stray end tags; misnested inline tags; huge numeric entities; `start` and `value` past i32; 20 MB data URIs.
- **Plain text.** Empty, 40 MB one line, 10 MB of newlines, control characters, and Markdown metacharacters (escaped on the way to Markdown).
- **CLI.** Stdin with `--from` (including Shift_JIS CSV and XLSX); empty input; missing and unknown extensions; a wrong extension; output equal to input by path, `./` path and symlink (all refused, input intact); a hard link to the input (written through a temporary file, input intact); a failed conversion leaves an existing output untouched and leaves no partial file; invalid `--delimiter`, `--page`, `--jobs` values; a broken pipe; non-ASCII paths.

## 4. Not covered

- **The wasm build.** Stack-overflow thresholds there were not measured.
- **Exact overflow frames.** No backtraces (see Summary); the quadratic sites in M1 (other than reference definitions) and M4 are measured, not traced.
- **`Utf8Reader` resynchronisation after invalid EUC-JP sequences.** By reading `src/io/cjk/mod.rs:376-390`, the nominal-length walk can disagree with the decoder after a bad lead byte followed by 0x8E or 0x8F, which could corrupt one character at a 64 KB boundary. I did not reproduce it.
- **Encoding mis-sniffs on short samples.** A contrived mostly-ASCII EUC-JP file with one 0x8F sequence was read as Shift_JIS; realistic text was not, so it is not reported as a finding.
- **Writers other than RTF and ODT for C2-style cycles from non-Markdown sources** (for example a DOCX or HTML input with self-referencing notes).
- **Output correctness beyond spot checks.** This was a robustness audit; outputs were verified only for the boundary-split and encoding cases.
- **XLSX, ODS and Numbers outputs from adversarial CSV** beyond a few cases, and batch mode (`-r`, `--jobs`) under hostile directory trees.
