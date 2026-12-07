# 2c-data-correctness: data and spreadsheet converter correctness

Binary: `A/bin/sublime` (A = the audit scratch dir). Repro inputs: `A/work/2c-data-correctness/repro/`.
All commands below are `A/bin/guard.py --secs 30 --mb 2048 -- A/bin/sublime convert IN OUT` unless noted.
References: Python csv/json/tomllib, PyYAML 6 (YAML 1.1), openpyxl, LibreOffice headless.

## 1. Summary

| Severity | Count |
|---|---|
| critical | 1 |
| high | 6 |
| medium | 9 |
| low | 5 |

No crash, hang or memory problem was seen (not the focus). The writers' typing rule (CSV -> XLSX/ODS/Numbers)
held up very well: a 3,000-row fuzz of number/date/time/boolean near-misses round-tripped byte-identical through
XLSX and ODS, and openpyxl read every typed cell with the exact value. The TOML reader and writer matched
tomllib on everything tried. The problems cluster in (a) the XML writer, (b) the YAML reader/writer corners,
(c) the XLSX reader's date/time and name handling, (d) one ODS format case, (e) unescaped control characters.

## 2. Findings

### C1 (critical) ODS: a number in a cell with the Text format (`@`) reads as an empty cell
- Where: `src/io/ods/numfmt.rs:1637` (`Kind::Text` arm: "a number that falls to a text section shows its literal text only").
- Repro: `repro/textfmt.ods` (LibreOffice's save of `repro/textfmt.xlsx`: A2=123, A3=45.5, both number cells with format `@`).
  `sublime convert repro/textfmt.ods out.csv` and `... out.json`.
- Observed: `id,note\n,num with @ format\n,x` and `[{"id":"",...}]`: the values vanish, exit 0, no loss line.
  Expected `123` and `45.5` (the file's own `<text:p>123</text:p>`, and what LibreOffice shows). `ods -> xlsx` keeps them (typed path),
  so only the text outputs (CSV, TSV, JSON, JSONL, Markdown and documents) lose them. The same happens on our own `xlsx -> ods -> csv`.
- Why it matters: ID / code columns formatted as Text but holding numbers are common (any XLSX with `@` on numeric cells saved as ODS).
- Fix: the "literal text only" rule is right for a text section that is the fall-through of a multi-section number format (`0;-0;;@`);
  when the style is a pure text style (its only section is text), show the number as General (or the cell's `text:p`).

### H1 (high) JSON/YAML/TOML -> XML writes a document with several roots (or none) when the single root member is an array
- Where: `src/io/xml/writer.rs:22-28` (one-member table calls `write_member`, which repeats the element for an array).
- Repro: `repro/xml_multiroot.json` = `{"r":[1,2]}` -> `out.xml`; also `{"rows":[{"a":1},{"a":2}]}` and `{"r":[]}`.
- Observed: `<r>1</r>\n<r>2</r>` (two roots), and for `[]` only the XML declaration. Exit 0, no warning. Python's XML parser
  and our own reader refuse it (`content after the root element` / `expected the root element`). `{"data":[...]}` is the most common API shape.
- Fix: treat "single member whose value is an array (or flattens to != 1 element)" like the other no-single-root cases: wrap in `<root>` with the warning.

### H2 (high) Control characters are written raw into XLSX, ODS and XML: the files are corrupt for other readers
- Where: `src/io/xml/mod.rs:10-35` (the escape helpers, used by the XLSX/ODS/XML writers) pass C0 controls, U+FFFE/U+FFFF through.
- Repro: `repro/ctl.csv` (cells `a\x01b`, `vt\x0bz`) -> `out.xlsx`, `out.ods`; `repro/ctl.json` -> xlsx/ods; `repro/j2x.json`, `repro/num.json` -> xml.
- Observed: exit 0. openpyxl: `not well-formed (invalid token)`. LibreOffice: the XLSX loads truncated (the cell and every later row are gone,
  silently); the ODS is `source file could not be loaded`. The XML output is refused by Python. Our own readers are lenient, so the
  repository's round-trip tests cannot see it. One stray control byte in a CSV or JSON string is enough.
- Fix: XLSX: write `_xHHHH_` (Excel's escape) for C0 controls other than tab/LF/CR; ODS and XML: drop or replace characters outside the XML 1.0
  Char production and report a loss.

### H3 (high) XLSX reader: a date-time in the last half second before midnight loses its time and shows the wrong day; a time shows `24:00:00`
- Where: `src/io/xlsx/reader.rs:583-589` (`serial_to_iso`: seconds rounded to 86,400 are neither carried into the day nor printed).
- Repro: `repro/date_round.xlsx` (openpyxl: 2024-08-08 23:59:59.6; time 23:59:59.7) -> csv. Also rows `dt_ms`, `datetime_frac` of `repro/types.xlsx`, C10 of `repro/hand.xlsx`.
- Observed: `2024-08-08` (expected `2024-08-09` if rounding, or `2024-08-08T23:59:59` as LibreOffice shows) and `24:00:00` (LibreOffice `23:59:59.70`).
  The typed paths inherit it: `xlsx -> ods` writes `office:date-value="2024-08-08"` (midnight of the wrong day), same into Numbers.
- Fix: round the whole serial to seconds first (`(serial * 86400).round()`), then split into days and seconds; or truncate like LibreOffice.

### H4 (high) XLSX reader: elapsed-time formats (`[h]:mm:ss`, `[mm]:ss`) are read as calendar dates
- Where: `src/io/xlsx/reader.rs:535-555` (`format_code_is_date` ignores bracket content, then `serial_to_iso` treats any serial >= 1 as a date).
- Repro: `repro/date_round.xlsx` row 3 (timedelta 30:05, openpyxl writes 1.2535 with `[h]:mm:ss`); `repro/types.xlsx` rows `timedelta`, `dur`; `repro/hand.xlsx` A4, B11.
- Observed: `1900-01-01T06:05:00` (expected `30:05:00`; LibreOffice and our own ODS reader show `30:05:00`). 100.000011574 days shows
  `1900-04-09T00:00:01` instead of `2400:00:01`. Timesheets and durations over 24 h are ordinary. `xlsx -> ods` keeps durations correctly; only XLSX's text path is wrong.
  Note our own XLSX writer uses `[hh]:mm:ss` for times, but refuses to type `24:00:00` and above, so our own files do not trip it.
- Fix: detect `[h]`/`[m]`/`[s]` and print total hours `HH:MM:SS` without a day part.

### H5 (high) XLSX reader: a worksheet whose elements carry a namespace prefix reads as an empty sheet, exit 0
- Where: `src/io/xlsx/reader.rs:165-228` (element names matched as `"sheetData"`, `"row"`, `"c"`, `"v"` without stripping a prefix).
- Repro: `repro/prefixed.xlsx` (same cells as rows 1-5 of `repro/hand.xlsx`, written as `<x:worksheet xmlns:x=...><x:sheetData><x:row>...`) -> csv / json.
- Observed: 0-byte CSV, `[]` JSON, status ok, no warning. LibreOffice reads the five rows. Prefixed SpreadsheetML is what some Open XML SDK /
  reporting-tool exports write. (Only the worksheet part was prefixed here; workbook/sharedStrings/styles with prefixes were not tried.)
- Fix: compare local names (strip everything up to `:`) in every SpreadsheetML part.

### H6 (high) Duplicate or blank header cells produce JSON objects with duplicate keys (CSV/TSV/XLSX/ODS -> JSON, JSONL)
- Where: `src/converters/csv_to_json.rs:75` on (header used verbatim as keys).
- Repro: `repro/duphdr.csv` (`a,a,b\n1,2,3`) -> json gives `[{"a":"1","a":"2","b":"3"}]`; `repro/types.xlsx` -> json gives rows like
  `{"label":..,"value":..,"":"","":"merged","":""}`.
- Observed: exit 0 "lossless", but every standard JSON parser keeps one of the duplicates: here the `merged` cell under a blank header is
  lost to Python's json (last one, an empty string, wins). Blank header cells are the normal case for sheets wider than their header row
  (the reader pads rows to the sheet's width), so most real workbooks with a note beside the table hit it. Converting such JSON on to YAML/TOML
  then fails or writes invalid output (M7).
- Fix: make keys unique (`a`, `a_2`; `column_3` for blank) with a loss line, or at least warn.

### M1 (medium) JSON -> YAML (claimed lossless) loses a member named `<<`; the reader treats a quoted `"<<"` as a merge and drops scalar merges silently
- Where: `src/io/yaml/writer.rs:168-196` (`is_plain_safe` lets `<<` through); `src/io/yaml/reader.rs:770` (merge detected by key text, quoted or not; non-mapping merge values discarded).
- Repro: `repro/merge_key.json` = `{"ops":{"<<":"shift-left","x":1},"m":{"<<":{"a":1},"b":2}}` -> yaml -> json.
- Observed: YAML has plain `<<:` keys; back gives `{"ops":{"x":1},"m":{"a":1,"b":2}}`, exit 0 both ways. PyYAML raises on `<<: shift-left`
  ("expected a mapping or list of mappings for merging"). `"<<": 1` (quoted, `repro/yaml_ws_line.yaml`) reads as `{}`; PyYAML gives `{'<<': 1}`.
- Fix: writer quotes `<<`; reader merges only an unquoted `<<` and errors (or keeps the key) when the value is not a mapping/list of mappings.

### M2 (medium) YAML reader: an escaped line break in a double-quoted scalar eats the whitespace before the backslash
- Where: `src/io/yaml/reader.rs:1192-1194` (`fold_quoted` trims trailing blanks even when called for `\`+newline, and also trims blanks that came from escapes such as `\t`).
- Repro: `repro/dq_escape.yaml`, e.g. `e: "one \` newline `two"`.
- Observed: `"onetwo"`, `"xy"`, `"x y"`; expected (spec 7.3.1, PyYAML) `"one two"`, `"x y"`, `"x   y"`. Hand-wrapped long strings lose the space between words.
  (The emitter form `"x\` newline `  \ y"` reads correctly.)
- Fix: in the escaped-break case do not trim `out`; in the fold case trim only literal source whitespace, not escape results.

### M3 (medium) YAML reader: whitespace-only lines inside/at the end of a block scalar lose their extra spaces, so JSON -> YAML -> JSON changes strings
- Where: `src/io/yaml/reader.rs:1326` (a line of only spaces is counted as empty even when it is longer than the block's indentation).
- Repro: `repro/yaml_ws_line.yaml` (`s7: |-\n  a\n   \n`) and `repro/yaml_write.json` -> yaml -> json (keys s2, s7, s8, s22).
- Observed: `"a\n "` reads as `"a"`; `"true \n "` -> `"true "`; `"- a\n- b\n\n \n"` -> `"- a\n- b\n"`. PyYAML returns the originals from our YAML,
  so the writer's output is right and the reader is wrong. Breaks the documented lossless JSON -> YAML -> JSON round trip without a loss line.
- Fix: a line is empty only if it has no more than `indent` spaces; otherwise its content is the spaces past the indentation.

### M4 (medium) CSV/TSV reader drops blank lines, so empty values of a one-column file disappear on "lossless" paths
- Where: `src/io/csv/reader.rs:151-152` (deliberate, tested by `skips_blank_lines`, but not in `DOCS/formats/csv.md`).
- Repro: `repro/onecol.csv` (`a\nx\n\ny\n""\nz`) -> tsv / json / xlsx.
- Observed: 4 data rows become 3 (the unquoted empty one is dropped; the `""` one is kept). Python csv yields `[]` for the line and LibreOffice keeps
  an empty row, so row numbers shift against every other tool. Multi-column files with blank separator lines lose those rows too.
- Fix: keep a blank line as a record of one empty field (at least when the header has one column), or document it and report a loss.

### M5 (medium) XLSX reader does not decode `_xHHHH_` escapes in strings
- Where: `src/io/xlsx/reader.rs:413-433` (shared strings) and the inline string path.
- Repro: `repro/hand.xlsx` C1 = `_x000D_esc_x0041__x005F_x` -> csv.
- Observed: the text verbatim; LibreOffice and openpyxl give CR + `escA_x`. Excel writes `_x000D_` for every CR in a cell (Windows line breaks
  pasted into cells), so real workbooks show literal `_x000D_` in the output.
- Fix: decode `_xHHHH_` (and `_x005F_` as the escape for `_`) in `t` text.

### M6 (medium) XLSX/ODS writers silently exceed the sheet limits
- Where: `src/io/xlsx/writer.rs`, `src/io/ods/writer.rs` (no check on row 1,048,576 / column 16,384).
- Repro: `python -c "print('n,v'); [print(f'{i},x') for i in range(1048580)]" > tall.csv`; a 16,390-column `wide.csv`; convert to xlsx and ods.
- Observed: exit 0, rows up to `r="1048581"` and columns `XFE..XFJ` are written. LibreOffice opens both and silently drops everything past the
  limits (1,048,576 lines, 16,384 columns in its export); Excel treats out-of-range references as a damaged file. Our reader reads them back, so
  round trips look fine.
- Fix: report a loss (or refuse under `--strict`) and either stop at the limit or split into further sheets.

### M7 (medium) Duplicate keys in JSON are written as duplicate keys into YAML and TOML (invalid output, exit 0)
- Where: `src/io/json/value.rs:89-96` (no duplicate check into the hub); writers trust the tree.
- Repro: `repro/dupkey2.json` = `{"a":1,"a":2,"t":{"x":1},"t":{"y":2}}` -> toml, yaml.
- Observed: `a = 1\na = 2`, two `[t]` headers; our own readers then refuse the files (`key defined twice`, `duplicate key`), as do tomllib/PyYAML.
  JSON -> CSV keeps the last value silently (STATE.md Tech Debt mentions duplicate keys only for differing-key detection). JSON -> XML turns them into repeated elements (fine).
- Fix: on a duplicate key keep the last (as JSON parsers do) and report a loss, or refuse.

### M8 (medium, partly a reference quirk) YAML writer output is misread or refused by YAML 1.1 parsers (PyYAML, libyaml-based tools)
- Where: `src/io/yaml/writer.rs:168-196` (the 1.1 guard covers `yes/no/on/off` and `_` digits only) and the float formatter.
- Repro: `repro/yaml1_1.json` -> yaml; read with PyYAML.
- Observed (all valid YAML 1.2, so strictly PyYAML's schema, but the writer already aims to be 1.1-safe): string `"2001-12-14"` plain -> a date;
  `"12:30:00"` -> 45000 (sexagesimal); `"0b1"` -> 1; a string `"="` makes PyYAML refuse the whole document; floats `1e-7`, `1e21`, `1e300` are
  written without a dot and read as strings. Also raw U+2028/U+2029/U+0085 in plain scalars and keys break PyYAML's line structure, and raw
  U+FFFE/U+FFFF (not c-printable even in YAML 1.2) are refused.
- Fix: quote strings matching the 1.1 timestamp, sexagesimal, binary and `=` forms; write floats as `1.0e-7`; double-quote-escape U+0085, U+2028, U+2029, U+FFFE, U+FFFF.

### M9 (medium) JSON -> XML drops or changes values without a loss line
- Where: `src/io/xml/writer.rs` (element writer) and `src/io/xml/tree.rs` (character references).
- Repro: `repro/j2x.json`, `repro/num.json` -> xml -> json.
- Observed, each silent: an empty array member (`"x":[]`) is not written at all; a non-scalar `#text` (`{"r":{"#text":{"x":1}}}`) is dropped (`<r/>`);
  `\r` in text is written raw, so any XML parser reads it back as `\n` (`a\nb\r\nc\rd` -> `a\nb\nc\nd`; should be `&#13;`); `""` and `{}` both become
  `<e/>` and read back as `null`; leading/trailing spaces are written but trimmed on reading (the trimming itself is documented, the round-trip loss is not reported).
  Reader side: `&#13;` / `&#xD;` are folded to `\n` (a character reference must survive normalisation), and `&#0;` is accepted.
- Fix: escape CR as `&#13;`, report dropped empty arrays / non-scalar `#text`, keep character-reference CRs.

### Known finding confirmed (not counted): integers beyond i64 become floats
`src/io/json/value.rs:104`. `repro/num.json` -> yaml: `123456789012345678901234567890` -> `1.2345678901234568e29`, `9223372036854775808` -> `9223372036854776000.0`,
no loss line although JSON -> YAML is listed lossless (JSON -> TOML documents it). New detail: the YAML reader does the same (`big: 123...890` in
`repro/traps.yaml` -> float, no loss line) while `0xFFFFFFFFFFFFFFFFFF` becomes a string; `[1e999]` -> `.inf` silently; JSON `-0` -> `0`. JSONL/JSON copies keep the digits verbatim.

### L1 (low) XLSX date corner cases
`src/io/xlsx/reader.rs:590-599`: serial 60 (Excel's fictional 1900-02-29) and 61 both print `1900-03-01`; serial 0 and negative serials under a date format
print `00:00:00` (LibreOffice 1899-12-30 / 1899-12-29); a `t="b"` cell holding `true` reads `FALSE` (LibreOffice TRUE). `repro/types.xlsx`, `repro/hand.xlsx`.

### L2 (low) Loss lines from the tree converters say `at line 0, column 0`
e.g. `loss: yaml-to-json at line 0, column 0: inf: ...` (`repro/traps.yaml`, `repro/t1.toml`, `repro/x1.xml`). STATE.md says position-less errors dropped this; losses did not.

### L3 (low) XML with a declared non-UTF-8 encoding is refused with a misleading message
`repro/latin1.xml` (`encoding="ISO-8859-1"`) -> `line 2, column 11: invalid UTF-8`; `repro/utf16.xml` -> `expected the root element`. Not documented in `xml.md`;
the message should name the declared encoding. (Latin-1/cp1252/UTF-16 CSV is refused too; csv.md documents the Western code page refusal.)

### L4 (low) Hidden sheets are exported like visible ones, and a one-row sheet becomes `[]` in JSON
`repro/types.xlsx` -> json: sheet `Hidden` (state hidden, one row `secret`) is output with no note, and as `"Hidden":[]` because its only row is taken as the header.

### L5 (low) YAML reader accepts a few invalid documents
`nulls: [~, null, , ]` (empty flow entry) and `f: - not seq` read without error where PyYAML and the spec refuse (`y/c.yaml`, `y/e.yaml` under the work dir).

## Reference quirks (not our bugs)
- PyYAML is YAML 1.1: `on/yes/no` booleans, `0o7` and `1e3` strings, `1_000` ints, `-.5` string. Our reader follows the 1.2 core schema as documented (`NO` stays a string; `010` is 10 as documented).
- LibreOffice headless CSV export showed some cells with its default formats rather than the file's (`03/15/2023` for a `yyyy` cell, `02:35:09 PM`); the ODS's own `text:p` was used as truth instead, and our ODS reader matched it on every cell but C1.
- LibreOffice shows some 1970 date-times one second early even when the ODS holds the exact `office:date-value` (14 cells in the fuzz); openpyxl read all of ours exactly.
- LibreOffice uses the 1899-12-30 epoch for serials below 61 (shows 1899-12-31 for serial 1); we follow Excel (1900-01-01).
- openpyxl writes floats with 16 digits (`0.1+0.2` stored as `0.3`, 2^53+1 as `...992`), so "numbers as stored" is what we printed.
- Python csv (default dialect) agrees with our handling of stray quotes, including a TSV field starting with an unbalanced `"` swallowing the following lines.

## Documented losses seen (as documented)
JSON -> XLSX/ODS typing by form (`"1"` -> number, `"TRUE"` -> boolean, JSON `true` and `1.0` -> text); percent/currency raw in XLSX text output; every XML/CSV value a string; TOML dates as strings and Feb 30 accepted; nulls dropped into TOML; XML mixed-content order; text ISO dates becoming date cells; XLSX `yyyy`-style formats shown as full ISO dates.

## 3. Checked and fine
- Numbers: 0.1, 1e300, 5e-324, 1.797e308, -0.0, 2^53+1, i64 min/max keep exact text through JSON -> YAML/TOML/XML/JSONL and back; `1.0` vs `1` kept distinct; `"007"`, `"1.0"` stay strings everywhere (quoted in YAML/TOML, text cells in XLSX/ODS/Numbers).
- YAML 1.2 scalar resolution (52 trap scalars), block/flow structure, anchors, merges, multi-document, block scalar chomping vs PyYAML (apart from M2, M3).
- TOML reader vs tomllib: all scalar forms, all four datetime kinds kept verbatim (offsets, fractions), strings, dotted keys, arrays of tables, 30 invalid inputs refused alike. TOML writer: 65 fuzz documents re-read identically by tomllib and by us.
- JSON validity vs Python json (25 malformed/edge inputs), JSONL blank lines, CRLF, non-object lines.
- CSV quoting (embedded newlines, quotes, delimiters, CR), BOM, CR-only line ends, ragged rows (reported), delimiter sniffing (semicolon, pipe, tab, traps), CSV <-> TSV re-quoting, all equal to Python csv.
- XML -> JSON mapping on attributes, CDATA, entities, namespaces, repeated elements; XML -> JSON -> XML -> JSON stable.
- XLSX reader: shared/rich/inline strings, `t="str"`, `t="d"`, errors, booleans, formulas' cached values (LibreOffice-made file), merged cells, 1904 epoch, sparse sheets, rows/cells without `r`, multi-sheet to folder/JSON, `--sheet`.
- ODS reader vs the file's displayed text on 65 typed cells (percent, currency, scientific, dates, durations, AM/PM, literals), formulas' values, merged cells.
- Written XLSX/ODS: open in openpyxl and LibreOffice with the right types (numbers, dates, date-times, times, booleans, text near-misses, 15/16-digit boundary, 1900-03-01 boundary, invalid dates as text); sheet-name cleaning and de-duplication; 3,000-row round-trip fuzz identical for XLSX and ODS, Numbers identical except `-0` -> `0`.
- xlsx -> ods and xlsx -> numbers typed paths (formats, durations) apart from H3.

## 4. Not covered
- Numbers documents against Numbers.app itself (only our writer -> our reader, and xlsx -> numbers -> csv); Numbers fixtures were not re-verified.
- Excel-made workbooks (none available; openpyxl-, LibreOffice- and hand-made only); shared formulas, array formulas, pivot/table parts; prefixed names in workbook/styles/sharedStrings parts.
- ODS specifics beyond LibreOffice re-saves: `table:null-date`, repeated rows/cells at scale, hidden/filtered rows, password protection.
- Time zones in spreadsheets (the formats carry none); `--delimiter` writing; Shift_JIS/EUC-JP CSV decoding; Markdown/document table paths.
- Very large inputs for performance or memory; the yaml-test-suite as a whole (only hand-written and fuzzed cases).
