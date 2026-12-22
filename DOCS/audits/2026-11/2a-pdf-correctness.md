# 2a-pdf-correctness: PDF reading and writing against reference tools

`A` = `<audit archive root>`,
`W` = `A/work/2a-pdf-correctness`. Binary under test: `A/bin/sublime`. Repros: `W/repro/`.

## 1. Summary

| Severity | Count |
|---|---|
| critical | 1 |
| high | 6 |
| medium | 6 |
| low | 8 |
| documented losses that matter in practice (not counted as bugs) | 5 |

Reading is exact on clean, simply encoded PDFs (repo fixtures, 34 of 38 macOS licence
translations, LibreOffice Latin/CJK output without ligatures, Chrome output), but three
font-handling gaps and one missing source of text cause large silent losses on very common
producers: Adobe PDF Library / Acrobat PDFMaker, LibreOffice with a ligature font, macOS
Quartz and LibreOffice for Indic/Thai, pdfTeX, and any filled form.

Writing produces valid PDFs every time (about 140 document and 17 image outputs: no pdfinfo/pdftotext/pdftoppm errors,
subset fonts embedded with ToUnicode, text round-trips), but tables can silently lose content
off the page (too wide, or a row taller than a page) and emoji come out invisible.

Corpus read: 19 repo text fixtures + 32 image fixtures, 26 PDFs I generated (LibreOffice,
Chrome, Ghostscript rewrites, PyMuPDF, cupsfilter), 54 system/app-bundled PDFs (38 licence
languages, Adobe samples, pdfTeX 550-page manual, Quartz files), 330 pdf.js test PDFs.

pdf.js corpus numbers (244 files where pdftotext finds text; shipped binary):
164 have every character a reference has (143 of those also in the same word order as one
reference), 42 partial, 38 produce no text at all; 8 refused as encrypted (documented), 1 panic.

To separate root causes I built a patched copy outside the repo (`W/patched`, target
binary kept as `W/patched/sublime-patched`) with two small changes (findings C1 and H1). With them: the five
affected Adobe samples and the two LibreOffice ligature/Indic files match pdftotext exactly,
16 pdf.js files improve and none get worse (179 complete instead of 164).

## 2. Findings

### C1 (critical) A simple font's code length is taken from its ToUnicode code space; most text is silently dropped

- where: `src/io/pdf/font.rs:194-198` (`Font::codes`, the non-composite branch).
- repro: `A/bin/sublime convert W/repro/simple-font-2byte-codespace.pdf out.txt`
  (hand-built: Helvetica/WinAnsi, ToUnicode with `<0000> <FFFF>` code space, as Adobe writes it).
- observed: `AD E CR AT R DC` and the whole second line (`Polished and professional.`) missing.
  Expected (pdftotext and PyMuPDF): `ADOBE ACROBAT PRO DC` / `Polished and professional.`
  Exit status 0, no warning.
- real files: 5 of the 6 Adobe-bundled samples (`W/sys/Adobe_*.pdf`, `Bus_Schedule.pdf`,
  `Complex_Machine.pdf`, producer "Adobe PDF Library", creator "Acrobat PDFMaker for Word" /
  InDesign) lose 40 to 75% of their characters; the 145-page `Fusion_Fuse_SDK.pdf` reads 8,261 of
  33,102 words; 16 pdf.js files (e.g. `issue14297`, `issue20324`, `issue7403`).
- cause: Adobe writes a two-byte code space in the ToUnicode CMap of one-byte (simple) fonts.
  Every string of two or more bytes is then read as two-byte codes with no mapping, and dropped.
  Simple fonts always use one-byte codes (PDF 32000 9.4.3); the ToUnicode code space says nothing
  about it.
- fix: in the non-composite branch always use length 1 (and look the code up in ToUnicode as a
  one-byte code). Verified in the patched build: all of the above read exactly as pdftotext.

### H1 (high) `/ActualText` over several glyphs leaves a false space after the span

- where: `src/io/pdf/content.rs:378-380` (`show`: glyphs after the first in a span `continue`
  without extending the recorded glyph's `end`).
- repro: `W/repro/actualtext-multi-glyph.pdf` -> `offic e staff` (expected `office staff`);
  `W/repro/lo-ligatures.pdf` (LibreOffice, any font with ligatures; here Linux Libertine G):
  `The offic e staff found the afflu ent offic ial fle eing with fifty waffle s; the fjo rd fli ght`;
  `W/repro/lo-thai-hindi.pdf`: `हि न्दी में पा ठ`, `ข้ อความภาษาไทย มนุ ษย์ ทั้ งหลาย`.
- real files: macOS `License.lpdf` Hindi (`W/sys/lic-hi.pdf`, Quartz): 15,361 words against
  pdftotext's 12,702. LibreOffice and Quartz both wrap ligatures and reordered clusters this way.
  `DOCS/LANGUAGES.md` marks Hindi/Thai PDF to text as working.
- cause: the span's text is attached to its first glyph only, whose `end` is the first glyph's
  advance; the next glyph outside the span starts a full glyph later, which exceeds `WORD_GAP`.
- fix: when a later glyph of the span is skipped, set the last pushed glyph's `end` to the
  advance after it. Verified in the patched build (ligature and Thai files exact). A smaller
  residue remains in Hindi (`कृ पया`): a combining mark placed with a negative offset still opens a
  gap; do not insert a space next to a combining mark (Mn/Mc).

### H2 (high) Simple fonts with a built-in encoding and no ToUnicode lose their symbol glyphs (all pdfTeX output)

- where: `src/io/pdf/font.rs:761` (`simple_encoding`: with no `/Encoding` the Standard table is
  assumed; the embedded font program's own encoding is never read).
- repro: `A/bin/sublime convert W/repro/pdftex-builtin-encoding.pdf out.txt` (two pages of the
  VirtualBox manual, pdfTeX 1.40): 0 bullets against pdftotext's 3; list items come out as plain
  lines, so Markdown sees no list either.
- real files: `W/sys/vbox-manual.pdf` loses all 1,310 `•` plus `→ ← ∗ ↔` (CMSY10, Type 1,
  "Builtin" encoding, code 15 = bullet); pdf.js `issue7403` (Type 1C, custom encoding) reads 5 of
  23 words. In a LaTeX paper this is every bullet and most math operators and Greek letters.
  Silent: exit 0, no warning.
- fix: when a simple font has no usable `/Encoding` entry for a code, read the encoding from the
  embedded program (Type 1 clear-text `dup N /name put`; CFF encoding + charset for Type 1C) and
  map names through the glyph list. Until then, count and report glyphs that had no Unicode.

### H3 (high) Text in annotations and form fields is not read; filled forms lose every value

- where: `src/io/pdf/text.rs:288` (`for_each_page` runs only `page_content`,
  `src/io/pdf/reader.rs:183`; `/Annots` appearance streams and field `/V` are ignored).
- repro: `A/bin/sublime convert W/repro/form-filled.pdf out.txt` -> `Application form / Name: /
  City:`; pdftotext also gives `Jane Q. Applicant`, `Springfield`, and the FreeText note
  `Reviewer note: approved on 2026-01-05`.
- real files: the pdf.js form and annotation tests (`issue15096` field values, `freetexts`, `issue20504`: an
  Acrobat page whose only text is five FreeText annotations reads as empty with the warning
  "scanned pages are pictures"). Not in `DOCS/formats/pdf.md` Known deviations.
- fix: after the page content, run each annotation's normal appearance stream (`/AP /N`, with its
  `/Rect`/`/Matrix`) through the interpreter, at least for Widget and FreeText; or document it.

### H4 (high) Paragraphs and lists collapse into one block when the paragraph gap is the page's most common line drop

- where: `src/io/pdf/text.rs:172` (`spacing.is_some_and(|usual| drop <= usual * 1.15)` overrides
  the 1.6-size block gap) with `common_spacing` at `:235`; and `src/io/pdf/markdown.rs:167`
  (list markers are looked for on a block's first line only).
- repro: `A/bin/sublime convert W/repro/lo-lists.pdf out.md` (LibreOffice bullets, nested
  bullets, numbered steps, paragraphs between them, 0.1in paragraph spacing). Output is one
  heading and one paragraph: `... jumps over the • First bullet item • Second bullet with ...
  1. Step one 2. Step two: ... a) sub step a b) sub step b 3. Step three ...`. Text output has
  no blank lines between the paragraphs either.
- cause: on a page of mostly one-line paragraphs (lists, short paragraphs, table rows) the most
  common drop is the paragraph spacing itself, so every paragraph "joins". The clause was added
  for rewritten CID fonts whose stated size is wrong.
- fix: only use the common-spacing clause when it is smaller than the size-based gap would
  suggest is impossible (e.g. when the stated size is implausible against the measured drops), or
  take the smallest frequent drop, not the most frequent. Independently, start a new item/block
  at any line that begins with a list marker, so a list directly under a paragraph is found.
  Chrome output shows the second half: `First bullet Second bullet 1. Nested one 2. Nested two`.

### H5 (high) PDF writer: a table row taller than a page runs off the bottom and its text is lost

- where: `src/io/pdf/compose.rs:840` (rows are kept whole; a row higher than the page is still
  drawn in one piece).
- repro: `A/bin/sublime convert W/repro/tall-table-row.md out.pdf` (a 2-column table, one cell of
  1,500 words). Exit 0, no warning; pdftotext finds 442 of the 1,500 words; the rest are below the
  page (rendered and checked). The same happens for Word/ODT documents that use a one-cell
  table for layout.
- fix: split a row across pages line by line when it does not fit an empty page.

### H6 (high) PDF writer: a table wider than the text area runs off the right edge

- where: `src/io/pdf/compose.rs:776` (`flush_table`: when the columns' longest words together
  exceed the width nothing shrinks or breaks; cell words are never split by characters, unlike
  paragraph words).
- repro: `A/bin/sublime convert W/repro/wide-table.md out.pdf` (14 columns, then a cell holding
  a 120-character word). Columns 10 to 13 and `LASTCELL` are outside the page (pdftotext finds
  none of them); exit 0, no warning. Rendered and checked.
- fix: when the least widths do not fit, scale the columns to the available width and break
  words by characters in cells (as paragraphs already do); a smaller font or a landscape page are
  alternatives. At minimum report the loss.

### M1 (medium) Glyph names the list does not know blank the code, even where the base encoding had a letter

- where: `src/io/pdf/font.rs:817` (`Glyph::Unknown => table[slot] = 0`).
- repro: `A/bin/sublime convert W/repro/type3-gnn-names.pdf out.txt` (pdf.js
  `perf_text_type3_vector`: Type 3 font, `/Differences [32 /g32 /g33 ...]`): empty output and the
  "scanned pages" warning; pdftotext reads all 993 words. Same for `perf_text_type3_bitmap`,
  `simpletype3font`. `W/repro/differences-gnn-names.pdf` is the hand-built form.
- fix: for an unknown name, try the usual producer patterns (`gNN`, `cidNN`, `aNN`, `CNN`,
  `glyphNN` -> code NN) and otherwise keep the code's own character rather than nothing.

### M2 (medium) Emoji are set from Apple Color Emoji, which draws nothing; no warning

- where: `src/io/font/system.rs` (font choice by character map alone) and the subsetter; seen
  through `src/io/pdf/compose.rs`.
- repro: `A/bin/sublime convert W/repro/emoji.md out.pdf` -> `W/repro/emoji.png`: blank gaps where
  `😀 🎉 👍 ✅` should be, in both poppler and MuPDF (the font has bitmap `sbix` glyphs and no
  outlines). Exit 0, no "set as ?" report. Reading the 188 MB font also takes this
  one-line conversion to about 184 MB peak (217 MB on the stress document).
- fix: skip fonts without `glyf`/CFF outlines for the glyph (fall back to a symbol font or `?`
  and report), or embed the bitmaps as images.

### M3 (medium) Text to PDF joins every line of a paragraph; line-structured text files are reflowed

- where: `src/io/pdf/compose.rs:1045` (`SoftBreak` -> space) fed by the text reader.
- repro: `A/bin/sublime convert W/repro/lines.txt out.pdf` -> `Shopping list: milk eggs bread`,
  `+----+----+ | a | b | +----+----+`, `Roses are red, Violets are blue.` LibreOffice keeps each
  line. `DOCS/CONVERSIONS.md` says this for text-to-docx ("line breaks inside a paragraph become
  spaces") but not for text-to-pdf, whose loss note is silent about it; leading spaces and tabs
  go too.
- fix: for a text source keep line breaks as hard breaks (or set text in Courier line for line
  when lines are short or aligned), and say so in the path's note.

### M4 (medium) "scanned pages are pictures" is reported for pages whose text was simply not decodable

- where: `src/converters/pdf_to_text.rs:55`, counted at `src/io/pdf/text.rs:293`.
- repro: `A/bin/sublime convert W/sys/lic-ko.pdf out.txt` (macOS licence, Korean, Quartz,
  Adobe-Korea1 without ToUnicode: the documented gap): output is one `®`, the message says
  "9 of 12 pages drew no text (scanned pages are pictures; their text is not read)". The same
  message appears for the Type 3 and annotation cases above. The other 3 pages produced a few
  stray characters and are not reported at all.
- fix: count glyphs shown that had no Unicode and report "N glyphs in fonts without a Unicode
  mapping were not read (font names)"; keep the scan message for pages with no text operators.

### M5 (medium) Reader memory grows with the document

- observed (`/usr/bin/time -l`): our own 1,390-page, 9.5 MB PDF (`W/out/big.pdf`, from
  `W/win/big.md`) -> text takes 1.67 s and 219 MB (pdftotext 2.6 s, 16.5 MB);
  `vbox-manual.pdf` (4.6 MB, 550 pages) 0.32 s and 91 MB (pdftotext 0.98 s, 27 MB);
  `garageband-lic.pdf` (2.1 MB) 93 MB against 14 MB. Speed is 2 to 3 times pdftotext's.
- likely cause: decoded streams/objects and fonts kept for the whole run; text is written page
  by page so nothing needs holding. Not investigated further.

### M6 (medium) A real-world pdf.js file panics (duplicate of 1a's finding)

- `W/downloads/pdfjs/bug1795263.pdf`: `panicked at src/io/pdf/object.rs:129:20: range start index
  451088 out of range for slice of length 355886` (SIGABRT). pdftotext reads its 10 words. Listed
  here only because it is a legitimate (truncated) file, not a crafted one; root cause is 1a's.

### Low

- L1 `src/io/pdf/compose.rs:616`: every word and every space is its own
  `BT /F1 11 Tf 1 0 0 1 x y Tm (word) Tj ET`. A page of prose is 36.7 KB before deflate (4.9 KB
  after); a 4.7 MB Markdown file becomes a 9.5 MB PDF in 1.83 s. One `BT`/`Tf` per line with `Td`
  and a single string would cut content streams several-fold.
- L2 Hyphen joining (`text.rs:302`) also joins real compounds broken at a line end:
  `Apple-`/`software` -> `Applesoftware` (Danish/Finnish/German licences, `self-`/`extracting` in
  `xcode-ack.pdf`). pdftotext does the same; PyMuPDF keeps the hyphen.
- L3 Base-14 fonts are not embedded (documented). On this Mac poppler substitutes a regular
  face for Helvetica-Bold/Oblique, so headings and bold look regular with loose spacing in
  `pdftoppm` (MuPDF renders them right). Viewer-dependent; embedding a metric-compatible system
  font when one exists would remove the risk.
- L4 Lists nested more than about 20 deep narrow to one character per line and then leave the
  page (`W/repro/deep-list.md`: levels 25 to 29 are not in the PDF). Cap the indent.
- L5 Writer details: combining accents are set as spacing glyphs after the letter (`e´ n˜`), a
  soft hyphen U+00AD prints as a hyphen, HTML `<caption>` is dropped, `display:none` text is
  shown, nested list number formats (`a)`) become `1.`.
- L6 Image to PDF: palette and 1-bit images are written as 8-bit RGB/gray (a 14 KB palette PNG
  -> 28 KB, 2.9 KB bilevel -> 5 KB); pixels are exact.
- L7 Text outside the page or clipped away is read (`fbm_howToUse_1.pdf`: 5,673 words against
  PyMuPDF's 752 visible ones).
- L8 A bold table header row at body size becomes a heading (`### Region Q1 Q2` from Chrome's
  table); footnote marks glue to the word (`office1`), documented as "footnotes are not read".

### Documented losses worth knowing about (not counted)

- Rotated pages: a landscape page stored with `/Rotate` and rotated text
  (`W/repro/rotated-page.pdf`; pdf.js `issue5747`, an OCR'd scan; `issue14415`, `issue14497`) reads
  as one to three letters per block: `A / cm / e A / n / n / u / al R / ep ...` with the warning
  "2810 glyphs are set rotated". Documented ("read glyph by glyph in drawing order"), but it makes
  whole documents unusable; grouping lines along the text direction (or applying the page
  rotation first) would fix the common case. Rotated labels in `Bus_Schedule.pdf` likewise.
- Right-to-left text comes out in visual order, letters reversed (`ملاعلاب ابحرم` for
  `مرحبا بالعالم`), in LibreOffice, Chrome and macOS licence PDFs (Arabic and Hebrew: word order
  ratio 0.01 against both references). `LANGUAGES.md` says "in drawing order".
- Korean/Chinese CID fonts without ToUnicode (every Quartz-made Korean PDF; `lic-ko.pdf`, the
  Korean part of `garageband-lic.pdf`/`pages-lic.pdf`) and Identity-H fonts without ToUnicode
  (`javauninstall-7r`, `issue11915`) read as nothing.
- Encrypted files refused (8 pdf.js files); headers and footers stay in the text; paragraphs
  split at page breaks; tables read as lines.
- Writer: no bidi or shaping (Arabic/Hebrew reversed and unjoined, Hindi conjuncts unformed),
  Letter portrait only (a landscape document reflows), headers/footers/page numbers dropped.

## 3. Checked and fine

Reading
- All 19 `tests/fixtures/pdf-text` and `pdf-japanese` files: identical words to pdftotext (or to
  PyMuPDF where pdftotext itself differs, e.g. the vertical and columns files).
- LibreOffice: two-column sections, tables, footnotes with running header/footer, landscape,
  justified hyphenated three-column text (hyphens rejoined as pdftotext does), accents, Greek,
  Cyrillic, math symbols, CJK (Japanese, Simplified/Traditional Chinese, Korean with ToUnicode):
  every character present, order equal to PyMuPDF. Ghostscript rewrites of the same.
- Chrome print of an HTML page (columns, table, lists, `pre`, CJK, form controls): matches except
  list structure (H4) and RTL.
- macOS licence PDFs in 34 languages (Latin, Greek, Cyrillic, Thai, Vietnamese, Japanese, three
  Chinese): 0 characters missing, word order 0.99 to 1.00.
- A page with `/Rotate` but upright text, text drawn out of order, `Tc` letter spacing, `Tz`,
  TJ kerning, cupsfilter text output, 105k- and 231k-word documents (0.2 to 0.3 s).
- pdf -> md/html/docx carry exactly the words of pdf -> txt (LibreOffice read the DOCX back);
  heading levels from size are right on the LibreOffice and pdfTeX files.

Writing
- About 140 document conversions (md, html, txt, 12 odt + 16 generated, 26 + 16 docx, 29 pages, 18 rtf, 4 epub,
  Shift_JIS/EUC-JP inputs, empty and whitespace-only files): all `status=ok`, pdfinfo/pdftotext/
  pdftoppm without a single error, subset fonts embedded with ToUnicode.
- Text round trip against pandoc's plain text and against LibreOffice's own PDF of the same
  DOCX/ODT: same words for body text, tables, lists, footnotes (set as numbered notes), CJK,
  Thai; page counts equal LibreOffice's on 10 of 11 documents (the other is the landscape one).
- Looked at rendered pages of the stress Markdown/HTML/text, DOCX tables/footnotes/lists, CJK/
  RTL/Indic: margins respected, long words and URLs broken, code wrapped on its band, images
  scaled to the page and moved to a new page when needed, headings kept with following text,
  45-row table split between rows across several pages, kinsoku line breaks in Japanese.
- Images: PNG (RGB, gray, palette, 16-bit, alpha, 1-bit, 300 dpi page size), WebP, TIFF, BMP,
  TGA, PPM extracted with `pdfimages` are pixel-identical; JPEG (baseline, progressive, gray,
  CMYK) embedded unchanged; three-image merge has three pages.
- 4.7 MB Markdown -> 1,390 pages in 1.8 s at 13 MB peak.

## 4. Not covered

- PDFs from Microsoft Word on Windows, InDesign beyond the Adobe samples, scanners' OCR layers
  (one pdf.js sample only), tagged-PDF structure, Type 3 fonts from dvips.
- The remaining ~30 partial pdf.js files after C1/H1 were only sampled; several are form/annotation
  text (H3), deep form nesting, or files where the references disagree with each other.
- Rendering in Preview/Quartz and Acrobat (only poppler and MuPDF were used); `--font`,
  `--effort max`, `--page` options; the WebAssembly build; Pages documents larger than fixtures.
- Vertical Japanese beyond the repo fixtures; PDF image extraction correctness (image path).
- Root cause of the reader's memory growth (M5).
