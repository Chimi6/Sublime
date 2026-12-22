# 3a-docs-documents: do the document-format docs match the tool?

`A` = `<audit archive root>`
`W` = `A/work/3a-docs-documents`. Repro inputs are in `W/repro/`, generators in `W/repro/*.py` (and `W/gen/`).
`S` = `A/bin/sublime` (reports `sublime 1.1.0`). Doc and source paths are relative to `~/Developer/Sublime`.

Scope: `DOCS/formats/{pdf,docx,odt,rtf,epub,markdown,html,pages}.md`, the document rows of
`DOCS/CONVERSIONS.md`, `DOCS/LANGUAGES.md`. Each claim was tested with a hand-made input (a docx, ODT,
RTF and EPUB built part by part, Markdown and HTML masters, PDFs made with PyMuPDF and by Sublime itself).
Bugs already found by 2a and 2b are cited by id and were not re-investigated.

## 1. Summary

The docs are mostly right about what is read and written; the element tables of `html.md`, `rtf.md`,
`odt.md`, `epub.md` and `markdown.md` held up almost line for line. The problems are (a) two false
encoding claims in `LANGUAGES.md`, one of which is silently wrong output, (b) notes in `CONVERSIONS.md`
that are shared between converters and are false for some of them, (c) `docx.md`, which is two releases
behind the reader, and (d) status lists and oracle paragraphs that were not updated when ODT, RTF and
EPUB arrived.

| Kind | Count |
|---|---|
| False claims (doc says it works or is refused, and it is not) | 11 |
| Undocumented losses | 9 |
| Stale references and stale text | 9 |
| Claims too vague to test | 6 |

By severity of the underlying behaviour (the brief's scale):

| Severity | Count | Items |
|---|---|---|
| critical | 1 | F1 |
| high | 3 | F2, F3, F4 |
| medium | 8 | F5, F6, F7, F8, U1, U2, U3, U4 |
| low | 23 | the rest |

`DOCS/CONVERSIONS.md` is byte-identical to `S paths --conversions`, so it is not stale as a generated
file; its problems are in the note strings in the source registry. Every `src/`, `tests/`, `scripts/`
path named in the ten docs exists. Every option the docs mention (`--page`, `--font`, `--effort`,
`--quality`, `--strict`, `--to`/`--from markdown-json`/`pages-json`) exists in `--help` and behaves as
described, with one exception (V1, the size claim for `--effort max` on docx).

## 2. Findings

### 2.1 False claims

**F1 (critical). Chinese (GBK, GB18030) and Korean (EUC-KR) text is silently misread as Japanese, not rejected**
- doc: `DOCS/LANGUAGES.md:24-25`: "Chinese and Korean legacy encodings (GBK, GB18030, Big5, EUC-KR) in
  text and CSV files: rejected with an error, not misread."
- where: `src/io/cjk/mod.rs:263-281` (`sniff` accepts any bytes that parse as Shift_JIS or EUC-JP with
  seven in ten pairs in JIS rows 1 to 47; GBK and EUC-KR share EUC-JP's byte ranges and their common
  characters land in those rows), called from `src/converters/input.rs:70,118,175`. `declared()`
  (`cjk/mod.rs:233`) only recognises Japanese names, so `<meta charset="gbk">` is ignored and the sniff
  runs anyway.
- repro (realistic paragraphs, 100 to 200 characters, reference text in `legacy-*.ref.txt`):
  `S convert W/repro/legacy-gbk.txt out.md`, likewise `legacy-gb18030.txt`, `legacy-euckr.txt`, and the
  `.csv` and `.html` of each (the HTML declares its charset).
- observed: exit 0, no warning, output is mojibake kanji: `中华人民共和国是工人阶级…` becomes
  `嶄鯖繁酎慌才忽頁垢繁竣雫…`; `대한민국은 민주공화국이다` becomes `企廃肯厩精 肯爽因鉢厩戚陥`; the CSV's
  header cells and values likewise. Big5 is rejected as the doc says (`legacy-big5.*`). Windows-1250/1251/
  1252/1253/1255/1256/874, ISO-8859-9 and KOI8-R paragraphs are all rejected (`western-*.txt`).
- expected: the error the doc promises.
- fix: refuse when a declared charset names a non-Japanese encoding; in `sniff`, require kana (rows 4
  and 5) among the pairs, which Japanese prose always has and GBK/EUC-KR text read as EUC-JP almost never has.
- doc text until fixed: "Chinese and Korean legacy encodings in text, Markdown, HTML and CSV files: Big5
  is rejected with an error. GBK, GB18030 and EUC-KR share their byte ranges with EUC-JP and are at
  present read as Japanese (wrong characters, no error); convert such files to UTF-8 first."

**F2 (high). ISO-2022-JP is not decoded in text, Markdown, HTML, CSV or TSV (only in XML)**
- doc: `DOCS/LANGUAGES.md:12` ("Shift_JIS, EUC-JP, ISO-2022-JP in text, Markdown, HTML, XML, CSV, TSV");
  `DOCS/formats/html.md:78-80`; `DOCS/STATE.md:9`.
- where: `src/converters/input.rs:63` (`String::from_utf8(bytes)` succeeds and returns, because
  ISO-2022-JP is seven-bit and so always valid UTF-8; `declared` and `sniff` are reached only on invalid
  UTF-8); `input.rs:113-118` does the same for CSV (`Ok(_) => None`). Only `decoded_input`
  (`input.rs:171-173`, XML) looks for a declaration or an ESC byte in valid UTF-8.
- repro: `S convert W/repro/iso2022jp.txt out.html` (also `.md`, `.html` with
  `<meta charset="ISO-2022-JP">`, `.csv`); `iso2022jp.xml` is the control.
- observed: exit 0, `<p>$BF|K\8l$N%F%9%H$G$9!#…(B</p>` with the ESC bytes passed through; the CSV's
  JSON has `"\u001b$BL>A0\u001b(B"` keys. The XML reads correctly (`日本語のテストです。…`).
- expected: `日本語のテストです。これは ISO-2022-JP で書かれた文章です。`
- fix: in `read_text_document` and `delimited_input`, when the bytes are valid UTF-8 and contain
  `ESC $ B` or `ESC $ @` (or a declared ISO-2022-JP charset), decode as ISO-2022-JP, as `decoded_input`
  does. Add `iso-2022-jp.txt/.csv/.html` to `tests/fixtures/japanese-input` (there is none today).
- doc text until fixed: LANGUAGES.md Japanese row: "Shift_JIS and EUC-JP in text, Markdown, HTML, XML,
  CSV, TSV; ISO-2022-JP in XML only; RTF code page 932". html.md: "…and Japanese (Shift_JIS, EUC-JP):
  the Japanese `charset` the page declares, else detected when the input is not UTF-8. A declared
  charset that is not Japanese is ignored. ISO-2022-JP is not decoded yet."

**F3 (high). Headings from Word, LibreOffice and pandoc documents are not headings in the Pages file**
- doc: `DOCS/CONVERSIONS.md` `docx-to-pages` ("paragraphs, headings, … reach Pages with its named
  styles"), `rtf-to-pages`, `DOCS/formats/pages.md:39-41`.
- where: `src/io/pages/writer.rs:5084-5095` (`pages_style_name` matches `"Heading 1"`, `"Heading 2"`, …
  exactly; Word, LibreOffice and pandoc name the styles `heading 1`, lower case, which
  `src/io/docx/reader.rs` keeps as written (its own test at `reader.rs:4181` asserts `"heading 1"`), so
  they fall to `_ => "Body"`).
- repro: `S convert W/repro/word-headings.docx h.pages && S convert h.pages - --to markdown`
  (the repo's `tests/fixtures/pages/sources/everything.docx`).
- observed: the direct `docx -> markdown` has 5 headings; through our Pages file there is 1 (the `Title`),
  the others are bold body paragraphs (`**Introduction**`). Same for `sources/toc.docx` (6 to 1), 2b's
  `pd-master.docx` (6 to 0) and `lo-master.docx` (3 to 0), `tests/fixtures/rtf/lo-custom-styles.rtf`
  (1 to 0). Markdown-made Word files (`Heading 1`, capitalised) and Apple's own Word exports keep theirs.
  Verified by reading the Pages file back with Sublime's reader and from the code; not opened in Pages.app.
- expected: Pages' `Heading`, `Heading 2`, `Heading 3`.
- fix: match the name case-insensitively, or better map by the paragraph style's outline level, which
  the model already has. (2b L1, levels 3 to 6 all on "Heading 3", is next to this.)
- doc text until fixed: "headings reach Pages' heading styles only when the source names them
  `Heading N`; Word's own `heading N` styles arrive as body text with the heading's look."

**F4 (high). Word equations do not reach ODT as formula objects or EPUB as MathML**
- doc: `DOCS/CONVERSIONS.md` `docx-to-odt` and `rtf-to-odt` ("equations (as formula objects) carry
  over"), `docx-to-epub` and `rtf-to-epub` ("equations (as MathML)"), `odt-to-docx`/`odt-to-rtf`
  ("formulas (as MathML) carry over"); `DOCS/formats/epub.md:83`.
- repro: `S convert W/repro/word-equations.docx eq.odt`, `… eq.epub` (four `m:oMath` in the source).
- observed: no `Object N/content.xml` in the ODT and no `<math` in the EPUB; the equations are runs of
  text, and anything Office Math keeps in structure is gone: the quadratic formula reads
  `x = -b b2 - 4ac2a`, the sum `n=1Nn2` (the `∑` lives in `m:chr`). The same file made from
  `equations.pages` does have four formula objects and three MathML chapters, so the claim is true for
  Pages sources only. `odt -> docx` and `odt -> rtf` write the formula's text, not MathML (`W/repro/o1.odt`:
  no `m:oMath` in the Word file; `rtf.md:66` says so itself).
- `docx.md:69,105` documents the reader side ("Office Math loses its structure; the text is kept"), so
  the behaviour is **documented** there; the false part is the shared converter note.
- doc text: `docx-to-odt`/`docx-to-epub`/`rtf-to-*`: "…equations from Pages (MathML) as formula objects;
  Word's Office Math equations as their text only (fractions, roots and operator signs are lost)".
  `odt-to-docx`/`odt-to-rtf`: "formulas as their text".

**F5 (medium). `docx.md` says comments, VML pictures and embedded objects are dropped; all three are read**
- doc: `DOCS/formats/docx.md:71` ("`w:pict`, `w:object`, `w:commentReference` | dropped"), `:100-101`
  ("Comments are not read"), `:106-107` ("Pictures Word cannot show inline (VML `w:pict`, embedded
  objects) are dropped"), `:38-51` (the parts table has no `comments.xml`, `commentsExtended.xml`, charts).
- repro: `S convert W/repro/d1.docx - --to markdown`.
- observed: `commented text[^c1]` with `[^c1]: **Alice**: COMMENTBODY`; `vml: ![](image1.png)`, the VML
  text box's `VMLBOXTEXT`, and `object: ![](image1.png)`. `docx -> odt` writes `office:annotation`,
  `docx -> rtf` the annotation groups. `tests/docx_document.rs:334,393` test comments, and the
  `docx-to-pages` note in CONVERSIONS says the same.
- doc text: row 71: "`w:commentReference`, `w:commentRangeStart/End` | comments from `comments.xml`
  with author, date and range; replies from `commentsExtended.xml`"; "`w:pict`, `w:object` | a VML
  picture (`v:imagedata`) as a picture, a VML text box's text, an embedded object's preview picture";
  delete the two Known deviations bullets; add `comments.xml` and `commentsExtended.xml` to the parts table.

**F6 (medium). `docx.md` says character spacing is dropped; it is carried**
- doc: `DOCS/formats/docx.md:108-109`.
- repro: `W/repro/d1.docx` (run `spaced`, `w:spacing w:val="60"`) to ODT and EPUB.
- observed: `fo:letter-spacing="3pt"` in the ODT, `letter-spacing: 0.25em` in the EPUB (and `odt.md:55`,
  `rtf.md:43` list letter spacing and scaling). Kerning, shadow, outline and emboss are dropped as written.
- doc text: "Kerning, shadow, outline, emboss, and text effects have no model fields and are dropped;
  character spacing and scaling are carried."

**F7 (medium). `pdf.md` calls every image-to-PDF path lossless; seven of eleven are conditional**
- doc: `DOCS/formats/pdf.md:12` ("Every image format to `pdf`: shipped, lossless").
- observed: `S check <fmt> pdf`: lossless for jpeg, bmp, qoi, pbm; conditional for png, webp, tiff, tga,
  ico, ppm, heic (16-bit to 8-bit, metadata dropped, first TIFF page, …), as CONVERSIONS.md lists.
- doc text: "Every image format to `pdf`: shipped; the pixels are kept exactly (lossless for JPEG, BMP,
  QOI, PBM; conditional elsewhere for what the image reader drops: 16-bit depth, extra pages, metadata)."

**F8 (medium). The comment notes for ODT and RTF to Markdown, HTML and text say comments are dropped; they are written as notes**
- doc: `DOCS/CONVERSIONS.md` `odt-to-markdown`, `odt-to-html`, `rtf-to-markdown`, `rtf-to-html`
  ("…headers and footers, comments, and tracked changes … do not [carry]"); `odt-to-text`, `rtf-to-text`
  ("all formatting, pictures, and comments are dropped").
- repro: `S convert W/repro/o1.odt - --to markdown` (`[^c1]: **Alice**: COMMENTBODY — **Bob**: REPLYBODY`);
  `S convert W/repro/r1.rtf - --to text` (`[3] Alice: COMMENTBODY`). docx and Pages do the same; their
  notes do not mention comments at all.
- doc text (all eight `*-to-markdown/html/text` notes of docx, pages, odt, rtf): "comments are written
  as notes (`[^cN]: **Author**: text`, replies after a dash)", and remove "comments" from the dropped lists.

**F9 (low). `markdown-to-pages` and `html-to-pages`: "images are not yet written" is out of date**
- repro: `S convert W/repro/m2.md m2.pages`; the package holds `Data/pasted-image-24.png` and reads back
  as `![data alt](pasted-image-24.png)`. Images by path or URL become links named by their alt text;
  footnotes are carried too. Block quotes, code blocks, code spans and rules lose their kind (`m3.md`:
  the rule disappears, code is body text).
- doc text: "…links become clickable hyperlinks, footnotes become Pages footnotes, and images given as
  data URIs are placed; other images become links, and quotes, code and rules become plain paragraphs
  (rules are dropped)".

**F10 (low). `pdf.md`: the scripts "read back through pdftotext as written" claim is false for Hebrew and Arabic, and is not a test**
- doc: `DOCS/formats/pdf.md:97-101`, inside the "Oracle: `tests/to_pdf.rs`" paragraph.
- repro: `S convert W/repro/scripts.md scripts.pdf && pdftotext scripts.pdf -`.
- observed: `םלוע םולש תירבע` and `ملاعلاب ابحرم` (reversed: the PDF is in logical order set left to
  right and pdftotext reorders it); `-raw` reverses each word. Hindi and Thai are as written. Sublime's
  own reader gives all four back as written. `tests/to_pdf.rs` has nine tests and none runs pdftotext,
  pdfinfo or pdftoppm (only `tests/pdf_text.rs` mentions pdftotext, for fixtures); these two sentences
  describe manual checks.
- doc text: "Checked by hand, not in CI: Greek, Cyrillic, Chinese, Japanese, Hindi, Thai and symbols set
  from this machine's fonts read back through pdftotext as written; Hebrew and Arabic read back reversed
  (they are set in logical order, left to right). Every Pages and Word fixture converts and poppler reads
  each without an error."

**F11 (low). `pages.md`: "the reader takes the ZIP form only"**
- doc: `DOCS/formats/pages.md:87-89`.
- repro: unzip `tests/fixtures/pages/lists.pages` into a folder named `bundle.pages`;
  `S convert bundle.pages out.md` works (exit 0, same Markdown).
- doc text: "A package saved as a folder (Index/, Data/, Metadata/) is read as well as the single-file
  ZIP. Documents from Pages '09 and earlier (an `index.xml` bundle) are not read."

Docs contradicted by earlier bugs (not re-investigated):
- `LANGUAGES.md:16` "Hindi and other Indic, Thai | PDF to text ✓": 2a H1.
- `pdf.md:125` "a simple font's [code length] from the ToUnicode code-space ranges": 2a C1 is this
  sentence implemented literally; "Symbol and Zapf Dingbats built-ins" as the only built-ins: 2a H2.
- `pdf.md:77` "rows kept whole across pages", "tables sized from their content": 2a H5, H6.
- `pdf.md:88-89` "a Markdown document set as PDF reads back … as the identical Markdown": true for the
  fixture, false for short documents (2a H4; `W/repro/numlist.md` comes back as one paragraph).
- `html.md:26-28` (comments tokenised): 2b H1. `html.md:71` and `odt.md:58`/`rtf.md:46` "nesting": 2b H2
  for Markdown, HTML and text output.
- `docx.md:60` "`w:sym` | a symbol character": 2b H3. `odt.md:57`, `rtf.md:45`, and "lists (restarts and
  start numbers kept)" in CONVERSIONS: 2b M4 and the resumed-list bug (`W/repro/o1.odt`: the
  `text:continue-numbering` list reads back as `1.`).
- `docx.md:17-22` "read back as code blocks": one fence per line, 2b. `odt.md:65` anchoring: 2b H7.

### 2.2 Undocumented losses

**U1 (medium). A page break inside a paragraph glues the words on each side**
- repro: `W/repro/d1.docx` (`<w:t>before page break</w:t><w:br w:type="page"/><w:t>after page break</w:t>`)
  and `W/repro/r1.rtf` (`before page\page after page`) to Markdown, HTML, text, PDF, EPUB.
- observed: `before page breakafter page break`, `before pageafter page` (docx to RTF and to ODT split the
  paragraph, which is right). The EPUB also does not start a chapter there, though `epub.md:75` says the
  body splits at page breaks.
- fix: have the Markdown projection and the EPUB writer end the paragraph (or at least emit a space) at
  an inline page break.
- doc text until fixed (docx/rtf/odt `-to-markdown/html/text/pdf/epub` notes): "a page break in the
  middle of a paragraph is dropped without a space".

**U2 (medium). Symbol-font text in RTF comes out as private-use characters or Latin letters**
- doc: `rtf.md:40` says "Symbol and Wingdings bytes map to their private-use characters, and bullets
  among them to real bullets", which is accurate but does not say what that means for output.
- repro: `S convert W/repro/r2.rtf - --to markdown` (`{\f1 abg\'b7\'e5}` in a `\fcharset2` Symbol font,
  which Word shows as `αβγ·∑`).
- observed: `abg` followed by U+F0B7 U+F0E5 (invisible or tofu in any Unicode font); the bullet is
  mapped only in list labels. Same family as 2b H3 for `w:sym`.
- doc text: "Symbol and Wingdings text keeps its private-use code points (U+F0xx) and ASCII letters set
  in Symbol stay Latin letters, so Greek and maths typed in the Symbol font do not read as Unicode in
  Markdown, HTML, text or PDF output; only list bullets are mapped."

**U3 (medium). ODT numbered lists whose level styles are empty elements read as bullets**
- where: `src/io/odt/reader.rs:1943-1954` (a self-closing `text:list-level-style-number` is given
  `ListLabel::None` without reading `style:num-format`).
- repro: `S convert W/repro/odt-selfclosing-list-level.odt - --to markdown` gives `- num one`,
  `- num seven` where the same style with a child `style:list-level-properties` gives `1.` and `7.`.
  LibreOffice and textutil always write the child, so this is unusual files only.
- fix: read the attributes in the self-closing branch through the same code as `list_level`.

**U4 (medium). Underline, superscript, subscript, capitals, highlight and hidden text in Markdown, HTML and text output**
- doc: the `docx/pages/odt/rtf-to-markdown/html` notes list "fonts, sizes, and colors" only.
- repro: `W/repro/d1.docx`, `o1.odt`, `r1.rtf`: `x<sup>` becomes `xsup` (so `x²` reads `x2`), underline
  and small capitals vanish, and text marked hidden (`w:vanish`, `\v`, `text:display="none"`) is removed
  from Markdown, HTML, text, EPUB and PDF with no notice. HTML could carry `<sup>`, `<sub>`, `<u>`.
- doc text: "…fonts, sizes, colours, underline, super- and subscript, capitals, and highlight are
  dropped; hidden text is left out".

**U5 (low). Page-number fields in the body print nothing**
- repro: `Page {PAGE} of {NUMPAGES}` in `d1.docx`, `r1.rtf`, `o1.odt` reads `Page  of ` in Markdown, HTML,
  text, EPUB and PDF (the cached result, 9 of 99, is discarded). Same root as 2b L8. `epub.md:92` lists
  "page-number fields" as not carried; the other notes do not.
- doc text: "page-number and page-count fields are empty outside page-based formats".

**U6 (low). Tabs become spaces in EPUB; soft hyphens are dropped everywhere; `w:ptab` is a tab**
- `d1.docx` to EPUB then Markdown: `tab	br` becomes `tab br`. `w:softHyphen` and RTF `\-` vanish in
  every output including ODT and docx round trips. Neither is in `epub.md`'s or `docx.md`'s lists.

**U7 (low). HTML reader: `sup`, `sub`, `u`, `mark`, `q` (its quotation marks), `ins`, and `title`**
- `html.md:56` covers these as "anything else: inline and transparent", so documented in principle, but
  `2<sup>10</sup>` reading as `210` and `<q>` losing its quotes deserve a line under Known deviations.
- The `html-to-markdown` note says "forms … are dropped": form text, labels and button text are kept
  (`form text BUTTONTEXT label` from `W/repro/h.html`); only `select`, `textarea` and input values go.
  Suggested: "scripts, styles, form controls' values, and layout are dropped".

**U8 (low). PDF writer picture formats**
- doc: `pdf.md:78` "PNG, WebP, BMP, TIFF, QOI, and ICO are read … unreadable (GIF has no reader yet)".
- repro: `W/repro/p1.md`: HEIC is embedded too; TGA and Netpbm pictures, which Sublime reads as image
  inputs, are shown by their alt text like GIF. The warning counts the web-address image twice (once in
  each line).
- doc text: "PNG, WebP, BMP, TIFF, QOI, ICO, and HEIC are read … unreadable (GIF, TGA, and Netpbm
  pictures are not read here)".

**U9 (low). PDF to Markdown: a numbered list directly after a bullet list joins it as bullets**
- repro: `W/repro/p2.md` to PDF and back: `1. num one` and `1) paren one` after two bullets read `- num one`,
  `- paren one`. Separated by a paragraph they keep their numbers (`W/repro/numlist2.md`).

### 2.3 Stale references and stale text

No broken path: every file, module, script and fixture directory named in the ten docs exists, and the
fixture counts hold (28 Pages fixtures and 28 reference exports, 24 PDF image fixtures and 6 invalid,
652 CommonMark and 24 GFM examples, 2,125 entities). The stale parts are prose:

- **S1** `pdf.md:5-8` (intro) and `:29` (status): "reads its text as plain text, Markdown, HTML, and Word,
  and writes PDF from Markdown, HTML, text, Word, and Pages". `S check` shows direct converters for
  `pdf -> odt`, `pdf -> epub`, and `odt/rtf/epub -> pdf` as well. Line 72 ("docx and pages through the
  document model") and line 78 ("Word, Pages, and RTF pictures") likewise omit ODT and EPUB.
- **S2** `pdf.md:88-101`: the oracle paragraph attributes to `tests/to_pdf.rs` checks it does not hold (F10).
- **S3** `docx.md:11-28` (status): no `docx <-> odt`, `rtf`, `epub`, `-> pdf`, `docx -> pages`.
- **S4** `docx.md:71,100-109`: the dropped-elements row and three Known deviations bullets describe an
  older reader (F5, F6).
- **S5** `html.md:6-8,12-13`: "a page reaches Markdown, text, Markdown JSON, and … Word"; `html -> pdf`,
  `pages`, `odt`, `rtf`, `epub` exist and `odt`, `rtf`, `epub -> html` exist.
- **S6** `rtf.md:5-6,12-13`: "every document format: Word, Pages, Markdown, HTML, text, and PDF (out)";
  ODT and EPUB go both ways, and `pdf -> rtf` exists as a two-step path through Word.
- **S7** `markdown.md:19-20` "a PDF renderer would build a tree from them when it needs layout" (it exists,
  `src/io/pdf/compose.rs`); `:83` "Four renderers consume the event stream today" (PDF and the events
  bridge to the document model make at least six).
- **S8** `pages.md:29-34`: `pages ->` status lists Word, Markdown, HTML, text; `odt`, `rtf`, `epub`, `pdf`
  are missing. `pages.md:224` "Equations reach Word as their MathML text" is right and contradicts the
  `pages-to-docx` note's silence on equations.
- **S9** `--help` (`sublime paths [--markdown]`) lists `--conversions` only in the command description;
  and "EXIT CODES … 2 completed with loss" was never seen: lossy paths, and runs that printed
  `warning:`/`loss:` lines (`W/repro/p1.md` to PDF, `W/repro/q.md`), all exit 0. Outside the ten docs, noted
  because the fidelity labels are what users would script against.

### 2.4 Claims too vague or impossible to test from the repository

- **V1** `docx.md:76-79` "`--effort max` … 39 to 40% smaller on long documents in twice the time". Measured:
  21% smaller on 229 KB of real prose (the repo's own docs as one Markdown file: 136,915 to 107,588
  bytes), 13% on 1.2 MB of random dictionary words, in several times the time (0.01 s to 0.06 s). ODT: 5 to 6%; EPUB: 0.3
  to 4%; PDF: 3.7 to 4.7% (the PDF figure of "2.5 to 3%" is close). Suggested: "about 15 to 40% smaller,
  most on documents with repetitive markup".
- **V2** Corpus figures: `odt.md:19-40`, `rtf.md:15-27`, `epub.md:19-45`, `pages.md:50-57` (89, 88, 64, 93
  documents; page-count matches; word recall). The corpora are not in the repository, so none can be
  checked; say where they live or mark them "measured on a private corpus on <date>".
- **V3** `text-to-odt`, `text-to-rtf`, `text-to-epub` reuse the Markdown note ("headings, paragraphs,
  emphasis, lists, tables, links, footnotes, and code carry over … images are kept only when the source
  holds their bytes"). Plain text has none of these; `text-to-docx`'s note ("paragraphs are runs of lines
  separated by blank lines; line breaks inside a paragraph become spaces") is the true one. Likewise
  every `*-to-pdf` note says "raw HTML is dropped" for sources that have none.
- **V4** `epub.md:75` "so a title alone above the chapters stays with them": a lone `# Title` with an
  intro becomes a chapter file of its own (`W/repro/w.md`, `ch001.xhtml`). If that is the meaning, say "a title
  alone above the chapters is not a split level; it makes a first chapter of its own".
- **V5** `pdf.md:20-22` "other pages and images are reported as dropped": other images on the page are
  reported (`warning: the page's largest image is kept and 1 other images are dropped`); other pages are
  not, beyond the static path note.
- **V6** `markdown.md:111` "Markdown -> JSON -> Markdown is a lossless round trip at the event level": the
  events are the same but text events can split differently (`[[wiki]]` comes back as `[`, `[wiki`, `]`,
  `].`), so the two JSON files are not byte-equal. Say "the same events up to where text is split".
  `LANGUAGES.md:3` "any language in a UTF-8 or UTF-16 file": UTF-16 needs a byte order mark (`html.md`
  says so; without one the file is refused).

## 3. Checked and fine

- **Paths**: all 81 pairs among pdf, docx, odt, rtf, epub, markdown, html, pages, text, markdown-json
  exist with the fidelity CONVERSIONS.md states; `--strict` refuses lossy and conditional ones (exit 3).
- **Options**: `--page` (PDF to text, Markdown, image; out of range is a clear error), `--font` (TrueType
  embedded as a subset, body in it, code in Courier, bold in the one face; a name-keyed CFF `.otf`, a
  missing file and a non-font are clear errors), `--effort` on docx, odt, epub, pdf (fast equals balanced),
  the "has no effect" warning for unused flags, `sublime formats` option lists.
- **markdown.md**: canonical writer form (ATX, setext for multi-line h1, `-`/`*` alternation, `*_a_*`,
  fences, `\` breaks, `***`, footnotes), the JSON shapes exactly as documented, NUL to U+FFFD, the tag
  filter, autolink literals, the text renderer (list markers, quote indent, padded tables, `text (url)`,
  footnotes as `[n] body`), every "extension not included" left as text.
- **html.md**: every row of the element table (`W/repro/h.html`, `h2.html`, `h3.html`): inline tags,
  `pre` with language, lists and `start`, loose detection, table head, alignment, spans as empty cells,
  footnotes in cmark-gfm, EPUB and ARIA markup, SVG cover image, checkboxes, the 14 skipped elements, block
  containers, whitespace rules, tag soup, entity handling with and without `;`, UTF-8, UTF-16 with a BOM,
  Shift_JIS and EUC-JP declared or sniffed, Western pages refused.
- **docx.md**: runs, `w:tab/br/cr/noBreakHyphen`, hyperlinks by id and anchor, `fldSimple` and complex
  fields, insertions kept and deletions dropped in Markdown and kept as changes in ODT/RTF, footnotes and
  endnotes, `mc:Choice` over `mc:Fallback`, `w:sdt`/`smartTag`/bookmarks transparent, inline and anchored
  pictures with alt text, `gridSpan`/`vMerge`, header rows, start overrides, the style names for quotes,
  code and rules, the style-`numPr` limitation, every Markdown-to-Word deviation listed (`W/repro/m2.md`).
- **odt.md**: character and paragraph properties, `text:s`/`tab`/`line-break`, links and fields, notes,
  comments with replies, tracked changes with the deletion put back (as `w:del` in Word), pictures with
  `svg:title`/`svg:desc`, formula objects, text boxes, shape text, OLE replacement pictures, checkboxes,
  spans, sections, `.fodt` refused, the written package (mimetype first and stored, manifest complete).
- **rtf.md**: code pages 437, 850, 874, 1250 to 1258, Mac Roman, `\mac`/`\pc`/`\pca`, 932 with byte pairs
  and half-width katakana, `\fcharset` per font for a dozen charsets, `\uN` with `\ucN` and surrogates, Chinese
  and Korean pages to U+FFFD as documented; stylesheet headings without `\outlinelevel`; fields; notes;
  comments; revisions; `\pngblip`, `\jpegblip`, `\dibitmap`; old `\pn` lists with start; merged cells both
  ways; sections; shapes' text; OLE result picture; form field result text.
- **epub.md**: spine order, `linear="no"` and the navigation document left out, notes in the chapter and
  in a notes file, cover first, pictures by escaped relative path, outside links kept and inside links as
  text, style sheets ignored; the writer's package (mimetype, OPF, nav, NCX three levels, stable
  identifier, per-chapter notes, list starts, spans, column shares, data-URI pictures only).
- **pages.md**: `pages <-> pages-json` round trip identical and slightly smaller; Pages equations to ODT
  formula objects and EPUB MathML; fixture counts.
- **pdf.md**: `%PDF-1.7`, Letter and one-inch margins, 11 pt body, 20/16/13/11 pt headings, 9.5 pt Courier
  code, blue links with URI annotations, `[n]` notes, `[x]`/`[ ]`, `•` and `n.`, `/Title` from the first
  heading, `/Producer`, base-14 fonts not embedded and others subset as Identity-H, `?` with a loss line
  for uncovered characters, tab as a space, long words split, pictures by path, `data:` URI, in a cell,
  by web address, missing; image merge (order, page per image, a non-image refused before writing, JPEG
  bytes unchanged in and out); text reading (form feeds, a text-less page reported, rotated text reported,
  hyphen joins, page-number blocks dropped, headings by size and by bold, `1.`/`1)` lists, encrypted
  files refused with either cipher).
- **LANGUAGES.md**: Shift_JIS and EUC-JP in text, Markdown and HTML; RTF rows for every script; Western
  text refused (nine encodings); Big5 refused; Chinese set in a Japanese font; uncovered characters as `?`.

## 4. Not covered

- Rendering in Pages.app, Word or LibreOffice: F3 was verified by reading our Pages file back and from the
  code, not by opening it in Pages.
- Corpus statistics and timing claims (V2), version history ("since 0.6.0"), and the IWA and object-model
  reference sections of `pages.md` (lines 91-218), which describe the format rather than behaviour.
- `pdf.md`'s font and layout tables for the text reader beyond what 2a tested (CMap families, width
  sources, vertical writing); embedded fonts in docx/ODT/EPUB; charts; `ConvertOptions::font/base` in the
  WebAssembly build.
- TSV and XML encodings, and the data rows of CONVERSIONS.md (another agent's scope); F1 and F2 were
  shown for CSV only as far as needed to confirm the shared code path.
