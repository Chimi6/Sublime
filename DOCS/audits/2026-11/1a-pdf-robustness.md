# 1a-pdf-robustness: malicious-input audit of the PDF reader

`A` = `<audit archive root>`
`R` = `A/work/1a-pdf-robustness/repro` (inputs, plus the generators `pdflib.py`, `g1.py` to `g7.py`, `fuzz.py`, `run.sh`).

Every repro is run as
`A/bin/guard.py --secs 30 --mb 2048 -- A/bin/sublime convert R/<file> A/work/1a-pdf-robustness/out/x.<ext>`
with `<ext>` = `txt` unless the finding says `png` or `md`. All line numbers are in `~/Developer/Sublime/src/io/pdf/`.

## 1. Summary

Scope: `document.rs`, `object.rs`, `lexer.rs`, `filter.rs`, `reader.rs`, `content.rs`, `font.rs`, `text.rs`, `markdown.rs`, read in full, then about 330 hand-built PDFs and 3,400 mutation-fuzz runs over the repo's PDF fixtures (targets txt, png, md).

| Severity | Count |
|---|---|
| critical | 19 |
| high | 0 |
| medium | 5 |
| low | 1 |

None of these is documented in `DOCS/formats/pdf.md` or STATE.md Tech Debt.

The reader holds up well against garbage inside streams, fonts and CMaps (no panic found there). Its weak points are structural:

- **File offsets are never checked against the file length.** One panic site (`object.rs:129`) is reachable from five different numbers in the file, and random mutation of valid fixtures hit it in 86 of 3,400 runs (2.5%), so ordinary damaged files will reach it too.
- **Recursion through `Document::get` has no cycle guard** (stream `/Length`, object streams, color spaces): three independent stack overflows from files under 1 KB.
- **There is no budget on decoded size, output size or work.** The only cap is 2 GB per Flate stage, so a few KB of input reaches the memory cap several different ways.
- **Depth limits without fan-out limits** (forms) and several per-item linear scans give hangs from files of 1 KB to 2 MB.

## 2. Findings

### Critical

**C1. Any file offset past EOF panics the parser**
- where: `object.rs:129` (`Parser::word` slices `self.bytes[start..self.at]` with `start > len`). Offsets arrive unchecked from `document.rs:68` (startxref, also negative via `as usize`), `:76` (`/XRefStm`), `:83` (`/Prev`), `:125` (xref table entry), `:180` (xref stream entry).
- repro: `R/startxref_past.pdf`, `R/startxref_neg.pdf`, `R/prev_past.pdf`, `R/xrefstm_past.pdf`, `R/entry_past.pdf`, `R/fuzz_object129.pdf` (587 bytes each, roughly).
- observed: `panicked at src/io/pdf/object.rs:129:20: range start index 99999999 out of range for slice of length 587`, SIGABRT. Expected: fall back to `rebuild()` or treat the object as missing.
- fix: make `Parser::new` clamp `at` to `bytes.len()` (or have `word` use `bytes.get(start..at).unwrap_or(&[])`), and reject offsets `>= len` where they are read. Note that the xref-entry case panics lazily in `get`, after `open` has succeeded, so the rebuild fallback does not cover it.

**C2. A stream whose `/Length` refers to itself (or a cycle) overflows the stack**
- where: `document.rs:321-332` (`get` -> `indirect` -> length closure -> `get`), no visited set.
- repro: `R/length_selfref.pdf` (584 bytes), `R/length_mutual.pdf`, `R/fuzz_stackoverflow_txt.pdf`, `R/fuzz_stackoverflow_png.pdf` (found by the fuzzer from repo fixtures).
- observed: `thread 'main' has overflowed its stack`, SIGABRT. Expected: ignore the length and use `find_endstream`.
- fix: resolve a `/Length` reference without recursion into stream parsing (parse the target as a plain object and accept only an integer), or pass a depth counter and return `None` past 1 or 2 levels.

**C3. An object stream listed as living inside itself overflows the stack**
- where: `document.rs:278` and `:336` (`object_stream(n)` -> `get(n)` -> `Entry::InStream { stream: n }` -> `object_stream(n)`).
- repro: `R/objstm_self.pdf` (491 bytes).
- observed: stack overflow, SIGABRT. Expected: error "object stream is not a stream".
- fix: in `object_stream`, require the container's entry to be `Entry::Offset` (the spec forbids object streams inside object streams) and fail otherwise.

**C4. Object stream `/N` is trusted for allocation**
- where: `document.rs:293` and `:305` (`Vec::with_capacity(count)`).
- repro: `R/objstm_hugeN.pdf` (652 bytes, `/N 1000000000000000000`).
- observed: `panicked at alloc/src/raw_vec/mod.rs: capacity overflow`, SIGABRT. Expected: "bad object stream".
- fix: drop the pre-sizing or bound `count` by `data.len() / 2`.

**C5. Cross-reference stream `/W` widths are unchecked**
- where: `document.rs:137-176`; `w as usize` on negative values, a wrapping `sum`, then `entry[..widths[0]]` at `:173`.
- repro: `R/xref_W_neg.pdf` (`/W [-1 1 1]`), `R/xref_W_huge.pdf`.
- observed: `panicked at src/io/pdf/document.rs:173:33: range end index 18446744073709551615 out of range for slice of length 1`. Expected: "bad cross-reference stream widths", then rebuild.
- fix: reject any width outside `0..=8` before computing `row`.

**C6. Predictor parameters: zero chunk size, and allocation by `/Columns`**
- where: `filter.rs:284-288` (`colors * bits * columns` wraps), `:294` (`chunks_mut(stride)` with stride 0), `:302` and `:308` (`vec![0u8; stride]`, once per row).
- repro: `R/f_pred_wrap0.pdf` (panic `filter.rs:294:25: chunk size must be non-zero`), `R/f_pred_cols_2e60.pdf` (`memory allocation of 1152921504606846976 bytes failed`, abort), `R/f_pred_cols_2e40.pdf` (memcap: 2 GB in 2.6 s from 665 bytes; `/Columns 8589934592` behaves the same).
- expected: an error for parameters that do not fit the data.
- fix: use checked arithmetic, and refuse when `stride == 0` or `stride > data.len()`. The same unchecked product is at `filter.rs:169-173` (`Predictor::of`).

**C7. No budget on decoded or produced bytes (decompression and amplification bombs)**
One root cause, five ways in:
- Flate: `filter.rs:13` caps each stage at 2 GB, which is itself above any sensible budget, and chains multiply. `R/f_flate_bomb_double.pdf` (3.8 KB, two Flate stages) -> memcap in 0.3 s. `R/f_flate_bomb_1g.pdf` (1 MB) -> 1.7 GB peak, "ok".
- RunLength (`filter.rs:409`) and LZW (`filter.rs:67`, `limit: None`) have no cap at all: `R/f_rl_bomb.pdf` (17 KB) -> memcap.
- `/Contents` arrays are decoded and concatenated per entry (`reader.rs:187-207`): `R/p_contents_amp.pdf` (34 KB; one 4 MB stream listed 5,000 times, no bomb needed) -> memcap in 1 s.
- ToUnicode text per glyph: `R/c_tounicode_amp.pdf` (2.9 KB; one code maps to 500,000 characters, shown 100,000 times) -> memcap in 1.7 s.
- `/ActualText` per marked span (`content.rs:381-382`): `R/c_actualtext_amp2.pdf` (1 MB) -> memcap.
- fix: one per-document budget for decoded stream bytes and for extracted text (for example a few hundred MB, far lower in the wasm build), charged in `filter::decode`, `page_content` and `Interpreter::show`; lower `LIMIT`; cap the length of one bfchar/ActualText replacement.

**C8. Content lexer is quadratic on unterminated strings**
- where: `lexer.rs:47-50` retries one byte later after a failed operand; `object.rs:269` (`literal_string`) scans to EOF each time. Same for `<<` dictionaries holding one.
- repro: `R/c_parens_300k.pdf` (882 bytes; a Flate stream of 300,000 `(`), `R/c_dictopen.pdf` (2 KB).
- observed: timeout at 30 s. Expected: linear.
- fix: when a string or dictionary fails because input ended, stop lexing (nothing after it can parse differently), or remember the failure position and skip to it.

**C9. Form XObjects: depth is limited, fan-out is not**
- where: `content.rs:77` and `:239` (text path, depth 8), `reader.rs:65-88` (image path, depth 8, every XObject entry followed).
- repro: `R/c_form_fanout.pdf` (957 bytes; a form that draws itself 30 times: 30^8 runs) -> timeout, 493 MB and growing. With 6 self-draws it takes 3.2 s. `R/i_form_fanout.pdf` -> `png` (910 bytes; 20 resource names for the same form) -> timeout.
- fix: keep a set of forms on the current stack and refuse re-entry (this alone removes the cycle), plus a per-page budget on form executions. On the image path, visit each form object once.

**C10. One long line is quadratic in text layout**
- where: `text.rs:67-69`: `line.text.chars().count() <= 1` is evaluated for every glyph over the whole open line.
- repro: `R/c_longline_1m.pdf` (1.6 KB; one string of 1,000,000 characters) -> 21 s; 3,000,000 characters -> timeout. The same glyph count on 20,000 normal lines takes 0.06 s.
- fix: keep a character count (or a `more_than_one` flag) on the open line, and evaluate it only after `column_follows` is true.

**C11. An inline font dictionary is reloaded on every `Tf`**
- where: `font.rs:1030-1061`: the cache is keyed by reference number, so a direct dictionary in `/Font` runs `Font::load` (ToUnicode inflate and parse) each time.
- repro: `R/c_tf_inline_font.pdf` (13 KB; 50,000 `Tf` operators, a 40,000-entry ToUnicode) -> timeout.
- fix: cache direct fonts too, keyed by the resources dictionary identity and name (or by the ToUnicode reference), and skip the reload when `Tf` names the font already current.

**C12. Inherited `/Resources` are cloned into every page**
- where: `document.rs:416-419` and `Page.resources: Option<Dictionary>`.
- repro: `R/p_inherit_clone.pdf` (1.9 MB; 20,000 pages inheriting a 20,000-entry font dictionary), `R/p_direct_kids_clone.pdf` (1.3 MB; kids written as direct `<<>>`) -> memcap in 0.6 s.
- fix: share resources with `Rc<Dictionary>`.

**C13. Every lookup in an object stream clones the whole stream**
- where: `document.rs:275-276` returns `objects.clone()`, called from `get` at `:336`, followed by a linear `find`.
- repro: `R/o_objstm_30k.pdf` (499 KB; 30,000 pages in one object stream) -> timeout. 5,000 objects take 2.1 s.
- note: this is also a performance cost on ordinary files with large object streams.
- fix: store `Rc<Vec<..>>` (or borrow from the cache) and index by the entry's `index` first.

**C14. Cross-reference rebuild is quadratic on streams with no `endstream`**
- where: `document.rs:201-230` calls `indirect` for every ` obj`; `object.rs:412` (`find_endstream`) scans to EOF and fails each time.
- repro: `R/r_rebuild_nostream_100000.pdf` (2.2 MB, no xref) -> timeout. 20,000 objects take 2.5 s.
- fix: once a scan from position p finds no `endstream`, record that and fail immediately for any start >= p.

**C15. A color space that refers to itself overflows the stack**
- where: `reader.rs:225` and `:261` (`space` recurses into the Indexed base with no depth limit).
- repro: `R/i_cs_indexed_self.pdf` -> `png` (827 bytes).
- observed: stack overflow, SIGABRT. fix: pass a depth and refuse an Indexed base that is itself Indexed (the spec forbids it), which also fixes C16.

**C16. Indexed over Indexed panics**
- where: `reader.rs:424` (`entry[..3]` on a one-byte palette entry).
- repro: `R/i_cs_indexed_indexed.pdf` -> `png` (880 bytes).
- observed: `panicked at src/io/pdf/reader.rs:424:74: range end index 3 out of range for slice of length 1`.

**C17. Image `/Width` and `/Height` are unchecked**
- where: `reader.rs:343` (`width * components * bits` wraps), `:505` (`width as u32` truncates), `:510` (`vec![0; width * channels]`).
- repro, all -> `png`: `R/i_w_2e62.pdf` (`capacity overflow` panic), `R/i_w_i64max.pdf` (`memory allocation of 9223372036854775805 bytes failed`), `R/i_w_wrap3.pdf` (width chosen so `width * 3` wraps to 2; passes the checks, then memcap at 2 GB in 0.4 s).
- expected: "PDF image data cut short" or a size error, as the 2^32-and-below cases already give.
- fix: reject dimensions above a sane limit (`u32`, and `width * height * channels` within the decoded budget) with checked arithmetic before any allocation.

**C18. `/Properties` dictionary is resolved and cloned on every `BDC`**
- where: `content.rs:247-256`.
- repro: `R/c_properties_clone.pdf` (501 KB; 20,000 property entries, 50,000 marked spans) -> timeout.
- fix: look the name up by reference in the resolved dictionary, and cache the resolved `/Properties` per stream.

**C19. Line-spacing tally is quadratic in distinct spacings**
- where: `text.rs:235-248` (`counts` is a `Vec` searched linearly per line).
- repro: `R/c_manylines_1m.pdf` (2.6 MB; 1,000,000 lines, each drop different) -> timeout. 300,000 lines take 2 s.
- fix: a `HashMap<i64, usize>`.

### Medium (slow, under the 30 s limit at the sizes tested)

**M1. Markdown body-size and heading-size tallies are quadratic in distinct sizes**: `markdown.rs:113-131` and `:133-148`. `R/c_manysizes.pdf` -> `md`: 7.2 s against 0.18 s for `txt` (1 MB, 200,000 sizes). Same for html and docx. Fix: bucket by rounded size in a map.

**M2. bfrange lookup is a linear scan per glyph**: `font.rs:989-993`. `R/c_bfrange_quadratic.pdf` (323 KB; 60,000 ranges, 500,000 glyphs): 13 s. Fix: sort ranges at parse time and binary search.

**M3. CID `/W` range and embedded cidrange lookups are linear per glyph**: `font.rs:309-311`, `:441-443`. `R/c_cidW_quadratic.pdf` (940 KB): 13.7 s. Same fix.

**M4. Page-tree cycle check is a linear `visited.contains`**: `document.rs:407`. 400,000 pages (33 MB, `g6.py` `many_pages(400000)`; not kept): 4.3 s against 0.34 s for 100,000. Fix: `HashSet`.

**M5. Array-open retry in the lexer**: `[0 ` repeated 300,000 times (`g4.py`, `c_arropen.pdf`) takes 4.3 s; each `[` reparses up to the 256-level depth limit. Covered by the C8 fix.

### Low

**L1. An out-of-range object number in a reference fails the whole object with a misleading error**: `/F1 99999999999999999999 0 R` gives `PDF dictionary key is not a name` (`object.rs`, `number_or_keyword`: the number parses as a real, so `0 R` is left over). `cases5/x_ref_big.pdf` from `g6.py`. Fix: treat an integer too large for `i64` followed by `g R` as a null reference.

## 3. Checked and fine

- Truncated files (cut at 20, 100, half, near the end), no trailer, no startxref, non-numeric startxref, empty file after the header, 400 bytes of junk before `%PDF`: clean error or successful rebuild.
- `/Prev` pointing at itself or 0, `/XRefStm` pointing at its own table, `/Root` referring to itself (16-step reference limit), xref table with a start or count of `i64::MAX`, xref stream `/Index` near `i64::MAX`, `/W [0 0 0]`, `/W [1 100 2]`.
- Page tree: a node that is its own kid, a kid that points back to the root, 100 levels of direct `/Kids` nesting (refused at 64), `/Contents` that is the page itself, a reference loop, or an array holding nulls, strings and missing objects.
- Object nesting: 100,000 nested arrays in an object, 200,000 nested `[` or `<<` in content (256-level limit holds; slow but finite, see M5).
- `q`, `BT`, `BMC` nested 300,000 deep; operators with no operands; `Q`/`EMC` underflow.
- `/Length` of `i64::MAX`, negative, or wrong with no `endstream`.
- Garbage through every filter (Flate, LZW, ASCII85, ASCIIHex, RunLength, DCT, and the unsupported JBIG2, CCITT, JPX, Crypt); ASCII85 group overflow; 100,000 filters in a chain; PNG predictor with a bad tag, negative parameters.
- Encrypted files (direct and referenced `/Encrypt`) are refused cleanly.
- Text state: sizes and matrices of 1e308, overflow to infinity, `nan`, zero `Tz`, a 5,000-digit number; txt, md, html and docx all complete.
- Fonts: `/FirstChar` at `i64::MAX` or negative, `/Widths` that refer to the font itself, `/Differences` with out-of-range codes and odd glyph names, `/Encoding`, `/FontDescriptor`, `/ToUnicode`, `/DescendantFonts` referring to the font itself, Type3 with zero, denormal or `nan` matrices (glyph procedures are never run, so no Type3 recursion), `/Font` that is a stream, an array, null, or a reference loop.
- CMaps: codespace and cidrange over `0..0xFFFFFFFF`, five-byte, zero-length and 1,000-byte codespaces, reversed ranges, CID overflow, bare operators, `/UseCMap` naming its own stream; bfrange over the full 32-bit range (skipped by the 0xFFFF span check), empty and odd-length destinations, lone surrogates. No embedded `usecmap` stream is followed, so there is no usecmap loop.
- Predefined CMaps (Shift_JIS, EUC, JIS, UCS2, UTF16, UTF8, UTF32, Identity-V, unknown) fed 3,001 random bytes.
- Images: bits per component of 0, 3, 32, negative, `i64::MAX`; short data; height of 4e9 with little data; 60,000 by 60,000 with no data (no memory used); zero and negative sizes; short Indexed palettes; missing lookup; ICCBased with `/N 0` or no stream; `/Decode` with `nan` or one entry; a soft mask that is the image itself, too short, or 1-bit; garbage DCT data.
- Inline images: lies about size, no `EI`, no `ID`, `ID` at the end, 200,000 empty ones, 300,000 bare `BI`.
- Mutation fuzzing: 3,400 runs over the 24 repo fixtures (also with their Flate streams unpacked so mutations reach content). Only C1 and C2 appeared; no other panic, hang or memory cap.

## 4. Not covered

- The WebAssembly build was not run; all results are from the native release binary on macOS. Huge lazy allocations that are harmless here (for example `/N 1099511627776`, or a 60,000 by 60,000 image header) may fail outright in wasm.
- No debug or overflow-checked build was made, so arithmetic that wraps silently in release (`document.rs:121`, `:168`; `font.rs` CID offsets) was judged from the code only.
- JPEG decoding of DCT images beyond one garbage case (the JPEG reader belongs to another audit area).
- Downstream writers (docx, html, epub, odt) with hostile text such as control characters from a ToUnicode map; only that they complete was checked.
- `compose.rs`, `writer.rs` and `tables.rs` (the PDF writer side) were not audited.
- Batch mode (`--jobs`) behaviour when one input crashes.
- Fuzzing was short (3,400 runs, no coverage guidance); a longer run with an unwind build would likely find more in `reader.rs` and `font.rs`.
