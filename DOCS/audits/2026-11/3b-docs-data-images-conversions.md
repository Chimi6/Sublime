# 3b: documentation audit, data and image formats, global docs, CONVERSIONS.md labels

Binary: `A/bin/sublime` (1.1.0, repo `~/Developer/Sublime` at `7592121`, clean tree).
Work dir: `A/work/3b-docs-data-images-conversions/` (`W` below). Repro inputs are in `W/repro/`.
Reference tools used: LibreOffice, openpyxl, PyYAML, tomllib, ImageMagick, poppler, `sips`.
`heif-info`/`heif-convert` do not run on this machine (missing `libx265.215.dylib`), so HEIC was checked against `sips` only.

## 1. Summary

| Severity | Count |
|---|---|
| critical | 0 |
| high | 1 |
| medium | 5 |
| low | 13 |

- **The generated docs are current.** `sublime paths --markdown` and `--conversions` reproduce `DOCS/FORMATS.md` and `DOCS/CONVERSIONS.md` byte for byte.
- **Labels sampled:** over 80 direct converters were exercised (list in section 3). Every image path labelled lossless was pixel-exact except BMP inputs with a 16-bit alpha mask (M2).
- **Most format-doc claims held.** The reader tables for TOML, YAML, XML, PNG, JPEG, WebP, TIFF, TGA, ICO, QOI, Netpbm and N64 match behaviour, apart from the items below.
- **The one high finding is a data change the docs deny:** Excel text cells that look like numbers become numbers in ODS.
- **The most common doc problem is stale text**: sections written when a format had fewer paths or an 8-bit-only writer.

Findings already known from earlier audits are cited in section 2 under "Doc claims contradicted by earlier findings" and not counted.

## 2. Findings

### H1 (high) xlsx -> ods turns text cells that look like numbers into numbers

- **Where:** `src/converters/ods.rs:611-668` (`typed_xlsx_cell`, `is_stored_number`).
- **Repro:** `sublime convert W/repro/txt.xlsx txt.ods`, then open `txt.ods` in LibreOffice (or export it to CSV).
  `txt.xlsx` holds one column of string cells (`t="s"`).
- **Observed:** these string cells are written as `office:value-type="float"`:

| Excel text cell | ODS value | LibreOffice shows |
|---|---|---|
| `1.50` | 1.5 | `1.5` |
| `1.0` | 1 | `1` |
| `0.10` | 0.1 | `0.1` |
| `1e5`, `1E5` | 100000 | `100000` |
| `-0.0` | -0 | `0` |
| `12345678901234567890` | 12345678901234567000 | `1.23456789012346E+019` |

  `007`, `+5`, `.5`, `5.`, `1,000` and `5 ` stay text. Exit 0, no loss line.
  Sublime's own ODS reader hides the change because it reads the cached `text:p` (`1.50`), so ODS -> CSV round-trips look exact.
  `ods -> xlsx` then writes the numbers on (`1.5`, `100000`), so the change spreads.
- **Expected:** text stays text. `DOCS/formats/ods.md` says "A cell is typed only when reading it back gives the same text, as for Excel" and "near misses stay text (`007`, `1.50`, `true`)". The CONVERSIONS label says "numbers, dates, times, and booleans typed with their number formats, everything else text".
- **Scope:** only `xlsx -> ods`. `csv -> ods`, `csv -> xlsx`, `xlsx -> numbers` and `ods -> xlsx` (from a LibreOffice-made ODS) keep these as text.
- **Partly documented:** `xlsx.md` Known deviations says cells pass as text and are typed "by their form", and STATE.md lists "Typed cells end to end" as future work. But the form rule used here is looser than the documented one (fifteen digits, no trailing zeros).
- **Fix:** have the Excel reader hand the cell's type to `typed_xlsx_cell` (a `t="s"`/`inlineStr`/`str` cell is text), or apply the workbook writer's `is_number_literal` plus fifteen-digit rule here as `csv -> ods` does.
- **Doc text until fixed** (ods.md Writing, and the xlsx-to-ods note): "From Excel, a text cell holding a plain decimal (`1.50`, `1e5`, a long digit string) is written as a number; identifiers past fifteen digits lose their last digits."

### M1 (medium) Exit code 0 does not mean lossless

- **Where:** `src/cli/args.rs:57` (help text), `DOCS/CONTRIBUTING.md:88-94`.
- **Repro:** `sublime convert W/repro/rgba.png x.jpg; echo $?` and `sublime convert m.md m.txt; echo $?`.
- **Observed:** exit 0 for conversions on lossy paths with no `loss:` line: PNG with alpha -> JPEG, -> PPM (alpha flattened), -> PGM (colour to luma), -> PBM (thresholded), Markdown -> text, any -> HEIC.
  Exit 2 appears only when a converter emits a loss event (16-bit reduced to 8, CMYK converted, a null dropped).
- **Expected:** help says `0 success (lossless)` and `2 completed with loss`.
- **Fix:** either emit a loss event for alpha flattening, luma conversion, thresholding and lossy encoding, or correct the text.
- **Suggested text:** `0 success (no loss reported; a lossy path can still exit 0, see 'sublime check')   2 completed with a reported loss`.

### M2 (medium) BMP with a 16-bit alpha mask loses its alpha on paths labelled lossless

- **Where:** `src/io/bmp/mod.rs:153` (`let has_alpha = bits == 32 && alpha != 0;`).
- **Repro:** `sublime convert W/repro/argb4444.bmp x.png` (also `argb1555.bmp`); both written by ImageMagick with a V5 header and an alpha mask.
- **Observed:** opaque RGB PNG, exit 0, no warning. Colour is right (4-bit channels replicate to 8).
- **Expected:** RGBA, or a reported loss. `bmp -> png`, `webp`, `qoi`, `pam`, `tga`, `tiff`, `pdf` are all labelled lossless.
- **Partly documented:** `bmp.md` says "a 32-bit image with an alpha mask ... reads as RGBA; otherwise opaque".
- **Fix:** honour a non-zero alpha mask at 16 bits too.
- **Doc text until fixed** (bmp.md Known deviations, which the file lacks): "A 16-bit image's alpha mask (ARGB4444, ARGB1555) is ignored: the image reads opaque."

### M3 (medium) A batch stops entirely when one input is already in the target format

- **Where:** `src/planner/mod.rs:117` ("input and output are both '{id}'; nothing to convert").
- **Repro:** `sublime convert W/repro/mix --to json --out-dir out` (`mix/` holds `a.csv` and `b.json`); `sublime convert W/repro/romdir --to v64 --out-dir out`.
- **Observed:** `error: input and output are both 'json'; nothing to convert`, exit 4, nothing written, including the files that could convert.
- **Expected:** the other files convert and the same-format file is skipped or copied. CHANGELOG says "one file's failure does not stop the rest".
- **Fix:** treat same-format inputs in batch mode as skipped (counted in the `done:` line), as unknown formats are.

### M4 (medium) n64.md: "Already in the target order. Copied unchanged, with a warning" is false for a file read by name

- **Where:** `DOCS/formats/n64.md:56`; behaviour from content detection in `format::detect` plus `src/planner/mod.rs:117`.
- **Repro:** `sublime convert W/repro/mis.z64 m.v64` (`mis.z64` is a byte-swapped ROM named `.z64`).
- **Observed:** warning "named as z64 but holds v64; read as v64", then `error: input and output are both 'v64'; nothing to convert`, exit 4, no output.
  The copy happens only with an explicit `--from z64` or on stdin.
- **Fix:** let the N64 pairs run when detection overrides the name, or correct the doc.
- **Suggested text:** "**Already in the target order.** With `--from` or on standard input: copied unchanged, with a warning. Read by name, the command line detects the order first and refuses with 'nothing to convert'."

### M5 (medium) csv -> json is labelled lossless but drops a header-only file's header and over-long rows

- **Where:** `csv-to-json`, `tsv-to-json`, `csv-to-jsonl`, `tsv-to-jsonl` entries in CONVERSIONS.md.
- **Repro:** `W/repro/header_only.csv` (`a,b\n`) -> json gives `[]`, exit 0; -> jsonl gives an empty file. `W/repro/ragged_long.csv` (`a,b\n1,2,3\n`) -> json drops `3` with a loss line, exit 2.
- **Expected:** a lossless label means no input loses data. `--strict` accepts this path.
- **Related known findings:** blank lines dropped (2c M4), duplicate headers (2c H6).
- **Suggested label:** conditional, "a file with only a header row becomes an empty array; cells past the header's width are dropped; blank lines are skipped; duplicate header names give duplicate keys".

### L1 (low) `--sheet` does not name the sheet on json -> xlsx/ods or any -> numbers

- **Repro:** `sublime convert W/repro/one.json one.xlsx --sheet Name` -> "warning: --sheet has no effect on json -> xlsx", sheet is `Sheet1`. Same for `csv -> numbers`.
- **Docs:** `sublime formats` lists `written: --sheet` for xlsx and ods; help says "or the name to give the sheet written"; xlsx.md says it "names the sheet a single table is written to".
- **Suggested text (help and xlsx.md):** "names the sheet written from CSV or TSV (`Sheet1` when absent); JSON, Markdown and Numbers output take their names from the source."

### L2 (low) csv.md: `--delimiter` does not take "any single character"

- **Where:** `DOCS/formats/csv.md:26`; `src/cli/args.rs:364` requires ASCII.
- **Repro:** `--delimiter '§'` -> "not a valid value ... expected one character (such as ; or |) or tab", exit 4. `:` works.
- **Suggested text:** "any single ASCII character but a quote or a line break". The help line "(; | or tab)" should say the same.
- **Also:** `csv -> csv` is refused ("nothing to convert"), so `--delimiter` cannot re-delimit a CSV directly. Worth a sentence: go through TSV or JSON.

### L3 (low) Conversion notes contradict themselves for HEIC output

- **Where:** reader notes in `src/converters/image.rs` as shown in CONVERSIONS.md.
- `jpeg-to-heic`: "the color profile and Exif are carried into PNG and JPEG and dropped elsewhere ...; HEIC ...: the color profile and Exif are carried". Observed: both are carried (`W/img/j/ex6.jpg` -> heic -> jpg keeps ICC and Exif, orientation 1).
- `png-to-heic`, `tiff-to-heic`, `pgm/ppm/pam-to-heic`: "16-bit samples stay 16-bit into PNG, TIFF, and Netpbm and become 8-bit elsewhere ...; 16-bit samples at 10 bits". Observed: 10-bit HEIC.
- **Suggested text:** JPEG note: "carried into PNG, JPEG, and HEIC and dropped elsewhere". 16-bit notes: "stay 16-bit into PNG, TIFF, and Netpbm, become 10-bit in HEIC and 8-bit elsewhere".

### L4 (low) Stale text in format docs

| File | Stale text | Actual | Suggested text |
|---|---|---|---|
| `png.md:5`, `:69` | "writes 8-bit images"; "one IHDR (8-bit, ...)" | 16-bit sources (PNG, TIFF, Netpbm, 10-bit HEIC) are written at 16 bits, as the same file's Known deviations says | "writes 8-bit images, or 16-bit when the source hands 16-bit rows" |
| `png.md` Status | lists only `png <-> bmp` | PNG pairs with every image format and PDF | list the pairs or point to CONVERSIONS.md |
| `tiff.md:38` | "one page: 8-bit gray, gray and alpha, RGB, or RGBA" | 16-bit gray, RGB and RGBA are written (`truergb16.png -> tiff` is 16-bit) | "8-bit, or 16-bit from a 16-bit source" |
| `xlsx.md:87-88` | "A package of six parts ... `workbook.xml` with one sheet" | multi-sheet workbooks are written (`json-to-xlsx`, `ods-to-xlsx`) | "six parts for one sheet, one more worksheet part per further sheet" |
| `xlsx.md:47-48` | "`csv -> xlsx` ... numbers, everything else text; one sheet" | ISO dates, times and `TRUE`/`FALSE` are typed (the table below it says so) | copy the CONVERSIONS note |
| `xlsx.md` writer table | "a plain decimal ..." | exponent forms (`1e5`, `1E-05`) are also written as numbers and read back verbatim | add "or a decimal with an exponent" |
| `xlsx.md:129` | "Excel-made fixtures are not yet in the set; the Mac session can add them" | still true of `tests/fixtures/xlsx` (four hand-built files); the "Mac session" reference is dated | drop the session reference or move the item to STATE.md Tech Debt |
| `csv.md:28-29` | "JSON to Excel goes through CSV" | `sublime check json xlsx` shows the direct `json-to-xlsx` | "a path through CSV (JSON Lines to Excel)" |
| `yaml.md:6-7` | "YAML reaches TOML and CSV through JSON" | `yaml-to-toml` is direct (the Status section says so) | "YAML reaches CSV through JSON" |
| `numbers.md` Status and target table | no ODS | `numbers-to-ods` and `ods-to-numbers` exist | add ODS to both lists |
| `qoi.md`, `netpbm.md` Status | "to and from png, bmp, jpeg, webp" | also TGA, TIFF, ICO, HEIC, PDF | "to and from every image format" |
| `xml.md` writer | "scalars text with `&`, `<`, `>`, and `\"` escaped" | `"` is escaped only in attributes; attributes also get `&#10;` and `&#9;` | say so |

### L5 (low) json -> csv/xlsx/ods: the label omits which roots are refused, and loss lines mislead

- **Repro:** `W/repro/obj.json` (`{"a":1,"b":"x"}`) and `W/repro/arr.json` (`[1,2,3]`), `k_arr.json` (`[["a","b"]]`) -> csv: exit 1, "JSON root must be an array of objects".
- **Label:** "nested values are written as JSON text ..." names no refusal, unlike `json-to-toml` ("the root must be an object").
- **Suggested addition:** "the root must be an array of objects, or an object whose members all are".
- **Also:** `[{"a":1}]` -> xlsx reports "loss: json-to-csv ... non-string scalar written as its JSON text" and exits 2, though the cell is written as the number 1. The line names the inner hop and describes no loss on this path.

### L6 (low) Sheet names: cleaning and renaming is silent, and a leading or trailing apostrophe is kept

- **Repro:** `W/repro/dup.json` -> xlsx. `a/b`, `a_b`, `A_B` become `a_b`, `a_b (2)`, `A_B (3)`; an empty name becomes `Sheet1`; `'q'` is kept as `'q'`.
- Excel does not accept a name that starts or ends with an apostrophe (not checked in Excel itself; the ODS writer strips them).
- xlsx.md says only "31 characters, none of `\ / ? * [ ] :`". **Suggested text:** "cleaned to what Excel accepts (31 characters, none of `\ / ? * [ ] :`), an empty name becomes `Sheet1`, and repeats get ` (2)`; the renaming is not reported."

### L7 (low) Metadata dropped without the warning other readers give

- TIFF: `W/repro/meta.tif` (ICC profile, 300 dpi) -> png prints nothing. tiff.md documents the drop; PNG, JPEG and WebP readers warn by name.
- PNG: `pHYs` is skipped silently (`W/repro/anc.png`: gAMA, tEXt and an unknown ancillary chunk are warned, pHYs is not), against png.md "ancillary chunks skipped and reported as warnings by name".
- Netpbm: a second image in a stream (`W/repro/multi.pgm`) is dropped with no warning.
- TGA: the ID field is dropped with no warning.
- APNG frames are reported as "acTL/fcTL/fdAT chunk dropped (metadata is not carried)", which reads as metadata, not as lost frames.

### L8 (low) csv -> markdown: leading and trailing spaces in a cell are lost on reading back

- **Repro:** `W/repro/md1.csv` -> md -> csv: ` lead ` returns as `lead`. Every Markdown special character is escaped and survives.
- **Suggested addition to the csv-to-markdown note:** "spaces around a cell's text are not kept by a Markdown table".

### L9 (low) json -> toml label omits the reordering

- `{"a":{"b":1},"c":2}` -> toml -> json gives `{"c":2,"a":{"b":1}}`. toml.md documents it under Known deviations; the CONVERSIONS note does not.
- **Suggested addition:** "plain members are written before sub-tables".

### L10 (low) json -> xml: an array root becomes `<item>` elements, undocumented

- `[1,2]` -> `<root><item>1</item><item>2</item></root>`. xml.md and the label say only "wrapped in `<root>`".

### L11 (low) Help text gaps

- USAGE shows `sublime paths [--markdown]`; `--conversions` appears only in the COMMANDS paragraph.
- `inspect` is listed under COMMANDS but not in USAGE.
- `sublime check png txt` fails with "unknown format 'txt'": `check` takes format ids (`text`, `markdown`, `jpeg`), not extensions. The help says only `<from> <to>`. **Suggested text:** "check <from> <to>: format ids as `sublime formats` prints them".

### L12 (low) README format list is behind

- README names "Pages and Numbers, Word, Excel, Markdown, HTML, RTF, PDF, plain text, CSV, JSON, and images". Missing: ODT, ODS, EPUB, YAML, TOML, XML, N64 ROMs.
- Everything else in README and `wasm/README.md` matched the code read (`wasm/sublime.js`, `wasm/src/lib.rs`, `.github/workflows/release.yml`): archive names, Rust 1.85, the five statuses, the five options, the API shape.

### L13 (low) Float edge cases on json -> yaml and round trips through Numbers

- `-0` (JSON integer) -> YAML `0`; `-0` in CSV -> numbers -> CSV returns `0`. Both paths otherwise round-tripped byte for byte.
- JSON `1e400` -> YAML `.inf` silently (already in 1d H1 and 2c).

### Doc claims contradicted by earlier findings (cited, not re-investigated, not counted)

| Doc claim | Contradicted by |
|---|---|
| CONVERSIONS `json-to-yaml` lossless; yaml.md "survives JSON to YAML to JSON" | integers past i64 and long decimals become floats (1d H1, 2c); a `<<` key, escaped line breaks, whitespace-only block-scalar lines (2c M1-M3); duplicate keys (2c M7) |
| CONVERSIONS `yaml-to-json`, `jsonl`/`json` number handling | same i64 finding on the YAML reader (2c) |
| xml.md "the root object's single member is the root element"; json-to-xml label | several roots or none when the member is an array (2c H1); dropped empty arrays and non-scalar `#text` (2c M9) |
| xlsx.md, ods.md, xml.md writers "inline string with whitespace preserved" / "strings basic..." | raw control characters written into XLSX, ODS and XML (2c H2) |
| xlsx.md "the serial as `YYYY-MM-DD`, `...THH:MM:SS`, or `HH:MM:SS` (seconds rounded)" | dates within half a second of midnight (2c H3); `[h]` durations read as dates (2c H4) |
| xlsx.md reader table (sheets read) | prefixed worksheet elements read as an empty sheet (2c H5); `_xHHHH_` not decoded (2c M5) |
| CONVERSIONS `csv-to-json` etc. lossless | duplicate headers give duplicate keys (2c H6); blank lines dropped (2c M4) |
| ods.md "a text format" fixtures; "cells as the spreadsheet shows them" | numbers under the Text format read as empty (2c C1) |
| ods.md "capped at LibreOffice's 1,048,576 rows and 16,384 columns" (reader); xlsx.md writer | writers exceed the sheet limits silently (2c M6) |
| jpeg.md "sampling factors 1 to 4" | sampling-factor panics (1c) |
| jpeg.md "EOI: the end; a truncated file is refused" | truncated scan data reported as success; a repeated scan doubles the output (1c) |
| heic.md "one picture ... up to 16384 pixels a side" | the writer emits sizes its own reader refuses (1c) |

## 3. Checked and fine

**Generated docs and CLI**
- `paths --markdown` and `--conversions` equal the committed files.
- `check` output, `--strict`, exit codes 1, 3 and 4, unused-flag warning and `--strict` refusal, `--quality` and `--effort` validation.
- stdin and stdout (`-`, no output), `--from`, `--to`, `--via`, `-q`, `--log-format json`, `SUBLIME_LOG`.
- Batch: `--out-dir`, trailing `dir/`, `-r`, `--jobs`, `--dry-run`, unknown formats skipped and counted.
- Several images into one PDF (a page each); content detection of an extensionless BMP.

**Data format docs**
- CSV: delimiter sniffing (semicolon, pipe, tab, one column, the stray-semicolon rule, quoted delimiters), `--delimiter` read and written, BOM, CR/LF/CRLF, RFC 4180 quoting, Shift_JIS and EUC-JP decoded, Western code pages refused.
- TOML: every reader-table row against `tomllib` (60 values) and 33 invalid documents; the only difference is integers past 64 bits, refused as documented. Writer layout, null reporting by path, float forms.
- YAML: core-schema resolution (26 scalars), tags, multi-document streams, merge-key order, anchors, block and flow forms, all listed refusals. 84 tricky strings as both values and keys survive JSON -> YAML -> JSON exactly.
- XML: the mapping table row by row, 14 refusals, writer escaping, root wrapping, name checks.
- XLSX: multi-sheet output to CSV (folder), JSON (object), Markdown (headings), stdout (first sheet plus a loss line); `--sheet` by name and number; missing sheet lists the sheets; writer typing table (36 near misses read back through openpyxl); CSV -> XLSX -> CSV and CSV -> ODS -> CSV byte-exact.
- ODS: Sublime's CSV of a LibreOffice-made ODS equals LibreOffice's own export for three sheets; number formats and merges survive XLSX -> ODS (checked in LibreOffice) and ODS -> XLSX (checked in openpyxl).
- Numbers: CSV -> Numbers -> CSV exact but for `-0`; `--sheet` by number, sheet name, missing name; fixtures read.

**Image format docs**
- Lossless labels, pixel-exact against ImageMagick at 16-bit depth: BMP (24-bit, 32-bit alpha, 8-bit and 4-bit palette, 1-bit) -> PNG, WebP, QOI, PAM, TGA, TIFF; QOI -> PNG, BMP, WebP, PAM, TGA, TIFF; PBM -> PNG, BMP, WebP, QOI, PAM, TGA, TIFF; BMP, QOI, PBM, JPEG -> PDF (alpha kept as a soft mask; JPEG bytes embedded unchanged).
- PNG: 16-bit kept into TIFF, PPM, PGM, PAM and reduced with a loss line elsewhere; interlaced 16-bit reduced with a loss line; palette with tRNS; gray key; unknown critical chunk, bad CRC, missing IEND, zero and oversized dimensions, bad depth refused.
- JPEG: 4:2:0 below quality 90 and 4:4:4 from 90; gray writes one component; progressive, 4:2:2, 4:4:0, 4:1:1 decode equal to libjpeg; CMYK and a cut file refused; Exif orientation applied and reset to 1; ICC and Exif carried to PNG, JPEG and HEIC; XMP and comment warned by name; `--effort` warned.
- WebP: lossy, lossy with alpha, lossless decode equal to libwebp; animation keeps the first frame with a warning; ICC warned; `--quality` warned.
- TIFF: none, LZW, deflate, PackBits, tiles, big-endian, palette, 16-bit RGB and RGBA, multi-page warning, CMYK loss line; JPEG, CCITT and floating-point refused.
- TGA (raw, RLE, gray, palette, bottom-left), ICO (largest entry, planned sizes, all PNG entries, source kept when it fits), CUR (hotspot warning, no writer), QOI (no end marker accepted, short data and channel 5 refused, colorspace byte 0), Netpbm (plain forms, maxval 15 and 1000 scaling, sample above maxval refused, BLACKANDWHITE).
- HEIC: default quality 50, `--quality` and `--effort` honoured, alpha, gray, odd sizes, 16-bit to Main 10 and back to 16-bit TIFF; `sips` reads every output.
- N64: all six conversions byte-exact against independently built files; misnamed ROM read by header; part words and three bytes refused with no output; no header warned; stdin.

## 4. Not covered

- Pixel accuracy beyond the lossless labels (audit 2d).
- Document formats and their labels (pages, docx, odt, rtf, epub, pdf, html, markdown), `DOCS/LANGUAGES.md`, `DOCS/STATE.md` beyond a grep of Tech Debt.
- The Numbers "Cells as Numbers shows them" table and the Excel-to-Numbers format table, beyond fixtures; outputs were not opened in Numbers.app or Excel.
- The ODS "Shown text" table beyond one workbook; a password-protected ODS (LibreOffice would not write one headless here).
- The WebAssembly build (read only, not built or run).
- Performance and memory figures quoted in the docs.
- HEIC against libheif (tools broken on this machine), and the `markdown -> xlsx/ods/numbers/csv` and `pdf -> image` labels.
