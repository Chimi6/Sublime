# 2b-document-correctness: document converters (docx, odt, rtf, epub, markdown, html, text, pages)

`A` = `<audit archive root>`
`W` = `A/work/2b-document-correctness`. Repro inputs are in `W/repro/`. Source paths are relative to `~/Developer/Sublime`.
Binary: `A/bin/sublime` (`S` below).

## 1. Summary

All 105 conversions of the main corpus ran without a crash, and no body text was lost on any of them. The
problems are in structure and in a few specific constructs: 8 high, 9 medium, 8 low. No critical findings.

| Severity | Count |
|---|---|
| critical | 0 |
| high | 8 |
| medium | 9 |
| low | 8 |
| documented losses noted | 7 |
| reference-tool quirks noted | 8 |

Corpus: three hand-written masters (`W/corpus/master.md`, `master.html`, `master.txt`) carrying numbered
tokens on every text unit; the same content made into docx/odt/rtf/epub by pandoc (`pd-master.*`), by
LibreOffice 26.8 from a flat ODT with merged cells, footnote, endnote, page break, restarted and continued
lists (`lo-master.*`), by LibreOffice from the HTML (`lo-html.*`), and by textutil (`tu-html.*`); the 75
Word-made files of pandoc's docx test corpus; three real EPUB 3 books (IDPF samples); the repo's Pages,
ODT, RTF and EPUB fixtures.

References: LibreOffice (text and XHTML export of our outputs and of the sources), pandoc (docx, odt, rtf,
epub readers; GFM re-parse of our Markdown), textutil, Pages.app (opened all 14 of our `.pages` outputs and
several of our docx/rtf outputs, exported to Word and PDF).

## 2. Findings

### High

**H1. Every HTML comment leaks `-->` into the output**
- where: `src/io/html/reader.rs:146`
- repro: `S convert W/repro/comment.html - --to markdown` (input `<p>Hello<!-- c --> world</p>`)
- observed: `Hello--> world`. A comment between blocks becomes a paragraph `\-->`. Same for an EPUB chapter
  (`W/repro/comment.epub` to text), and for every `html -> *` and `epub -> *` path (seen in docx, odt, rtf,
  epub, md, txt outputs of `W/repro/comment-and-cells.html`).
- expected: `Hello world`.
- cause: `end` is the offset inside `comment` (after the `!--` prefix was stripped) but is added to the
  position as if it were an offset inside `after`, so the reader stops three bytes early.
- fix: `self.position += 1 + 3 + end` (or search `after` for `-->`), plus a test with a comment inside a
  paragraph and one between blocks.

**H2. Text in nested tables is dropped from Markdown, HTML and text output**
- where: `src/document/markdown.rs:759-767` (`cells` only walks `Block::Paragraph`)
- repro: `S convert W/repro/nested-table.docx - --to text` (also `--to markdown`, `--to html`); the repo
  fixture `tests/fixtures/rtf/legacy.rtf` shows the same.
- observed: `Outer A | Outer B intro Outer B end`; `Inner 1` to `Inner 4` are gone. pandoc and LibreOffice
  keep them.
- expected: the inner table's text flows into the cell (as `DOCS/formats/html.md` promises for HTML nested
  tables), or the inner table follows the outer one.
- fix: in `cells`, recurse into `Block::Table` and emit its cells' paragraphs space-separated.

**H3. Word symbol characters (`w:sym`) come out as the wrong letters**
- where: `src/io/docx/reader.rs:3867` (`symbol_text`)
- repro: `S convert W/repro/sym.docx - --to text`
- observed: `alpha=a arrow=à check=ü smile=J lessequal=£`. pandoc gives `alpha=α arrow=🡪 check=✔ smile=☺
  lessequal=≤`. `x ≤ 5` typed with Insert > Symbol becomes `x £ 5` in every output format.
- expected: the Unicode character the Symbol or Wingdings glyph stands for, or at least the private-use
  code as the RTF reader does (`DOCS/formats/rtf.md:40`), never an unrelated Latin-1 letter.
- cause: the function subtracts 0xF000 and treats the byte as Latin-1, ignoring `w:font`.
- fix: map by font through Symbol and Wingdings tables (the RTF reader and `symbol_bullet` already hold
  part of one); fall back to the private-use code point.

**H4. A line break or block content inside a table cell breaks the Markdown table**
- where: `src/document/markdown.rs:588` (emits `HardBreak` inside a cell) and
  `src/io/markdown/writer.rs:283-287` (writes `\` plus a newline regardless of `in_table_cell`); for HTML
  sources the reader passes paragraphs and lists inside `td` straight through.
- repro: `S convert W/repro/cell-break.docx - --to markdown` (a Word table whose cell holds `1 Main St`,
  line break, `Springfield`); `S convert W/repro/comment-and-cells.html - --to markdown` (`<td><p>..</p></td>`,
  `<td><ul>..</ul></td>`, `<td>a<br>b</td>`).
- observed: the row is split across lines (`| Ann | 1 Main St\` then `Springfield |`). Re-parsed by pandoc
  the docx case gives a row `Ann | 1 Main St\` and a new row `Springfield`; the HTML case gives a table
  with a header and no body, followed by loose paragraphs and a list. Text output of the HTML case is
  broken the same way.
- expected: one row; a break inside a cell written as `<br>` or a space, block content flattened as the
  model projection already does for paragraphs.
- fix: in the Markdown writer, when `in_table_cell`, write hard and soft breaks as `<br>` (or a space) and
  flatten block starts to spaces; the text writer needs the same.

**H5. Numbering restarts at 1 after a nested list in Word and RTF written from Markdown, HTML and EPUB**
- where: `src/io/docx/writer.rs:1634-1646` (`instance_for`), `src/io/rtf/writer.rs:297`, fed by
  `src/document/from_events.rs:583` (`starts_list` set on the first item of a nested list)
- repro: `S convert W/repro/nested-list.md out.docx` (`1. one / 2. two / (1. nested a / 2. nested b) / 3. three`)
- observed: `w:numId` per paragraph is `1 1 2 2 2`: the third top-level item takes the nested list's
  instance, so LibreOffice and Pages both show `1. one, 2. two, 1., 2., 1. three`. In the RTF, our own
  `\listtext` says `1.`; Pages shows `2.`, textutil `1.`. ODT and Pages output of the same input are right.
- expected: `3. three`.
- cause: a new instance is made for any `starts_list` item and stored per style, whatever its level; the
  parent level then inherits it. A nested list of another kind (bullets in numbers) hides the bug.
- fix: key instances by (style, level-0 list) and open a new one only for a level-0 start, or keep a stack
  of instances per level and return to the parent's when the level drops.

**H6. A numbered list that continues after an interruption restarts at 1 in Markdown, HTML, text and EPUB**
- where: `src/document/markdown.rs:304-320` (`open_item` takes the start only from a `starts_list` item),
  `src/io/epub/writer.rs:563` (`start` written only when `starts_list`)
- repro:
  - `S convert W/repro/lists_continuing.docx - --to markdown` (Word-made, pandoc corpus): `1 2 3`,
    paragraph, then `1. Bop`. Word, pandoc and LibreOffice all number it 4.
  - `S convert W/repro/steps.md steps.epub`: three steps with a code block and a paragraph inside the
    items come out as three separate `<ol>` elements, so every reader shows `1. 1. 1.`.
  - `W/corpus/lo-master.odt` to md, html, txt, epub: `L25 continues as four` is numbered 1.
- expected: the list resumes at its running number (`4.` in Markdown, `<ol start="4">`).
- fix: count the items written per open list instance in the projection and the EPUB writer, and pass the
  running number as the start when a list reopens without `starts_list`.

**H7. ODT writer puts the wrong picture, or none, for floating pictures**
- where: `src/io/odt/writer.rs:809-811`
- repro: `S convert W/repro/float-then-inline.rtf out.odt` (a floating blue picture, then an inline red
  one); `S convert W/repro/lo-float.rtf out.odt` (LibreOffice-made RTF with three pictures).
- observed: first case, both frames in the ODT show the red picture and the blue one is not in the
  package; second case, no picture is written at all. The Word output of the same inputs is right.
- expected: each frame references its own picture.
- cause: `FloatingContent::Image` holds a media id (every other writer reads it so), but this writer looks
  it up with `self.document.image(id)`, the inline-image table, and then takes that image's media.
- fix: `let path = self.picture_path(*id)` directly; add a test with a floating and an inline picture.

**H8. Each line of a code listing becomes its own fenced code block**
- where: `src/document/markdown.rs:247-250` and `345-370` (`code_block` is per paragraph)
- repro: `S convert W/repro/adjacent_codeblocks.docx - --to markdown` (Word-made); also
  `W/corpus/lo-master.odt` and `W/corpus/pd-master.odt` (LibreOffice and pandoc write one "Preformatted
  Text" paragraph per line).
- observed: a 10-line listing becomes 10 fences with blank lines between; text output has two blank lines
  between code lines. pandoc gives one block. Our EPUB writer already merges them into one `<pre>`.
- expected: consecutive code-styled paragraphs form one code block.
- fix: in `blocks`, gather a run of adjacent `StyleKind::Code` paragraphs (same quote depth, not list
  items) and emit one block with a newline between paragraphs.

### Medium

**M1. Text boxes in a header or footer are written into the body**
- where: `src/document/markdown.rs:48-63` (walks every `document.floating`, including those with `repeats`)
- repro: `S convert W/repro/footer-textbox.docx - --to markdown`
- observed: the document ends with `**-2**`, the stale page number from a text box in the footer. Also in
  html and text. The converter note says headers and footers are dropped.
- fix: skip floating objects whose `repeats` is `Some`.

**M2. Moved text (`w:moveFrom`) is kept, so it appears twice**
- where: `src/io/docx/reader.rs:1220` (only `w:del` marks a deletion)
- repro: `S convert W/repro/track_changes_move.docx - --to markdown`
- observed: `Here is the text to be moved.` appears at both the old and the new place. pandoc and Word's
  final view show it once.
- fix: treat `w:moveFrom` as `w:del` and `w:moveTo` as `w:ins`.

**M3. Drop caps are split from their word and can land at the end of the document**
- where: `src/io/docx/reader.rs:1780` (`w:framePr` with `w:dropCap` becomes a positioned frame)
- repro: `S convert W/repro/drop_cap.docx - --to markdown`
- observed: `D` / `rop cap.` as two paragraphs; for the in-margin variant the paragraph reads
  `rop cap in margin.` and the `D` is the last line of the output. pandoc and LibreOffice give `Drop cap.`
- fix: when `w:framePr` has `w:dropCap`, prepend the frame paragraph's runs to the next paragraph.

**M4. RTF writer: a list restarting at 1 is not marked as a restart**
- where: `src/io/rtf/writer.rs:297-303` and `:535` (an override without `\listoverridestartat` when the
  start is 1)
- repro: `S convert W/corpus/master.md out.rtf`; `S convert W/corpus/lo-master.odt out.rtf`
- observed: LibreOffice continues the numbering across lists (`4 5 6 7` where the source has `1 2 3 4`;
  `6 7 8 9` where the ODT has `1 2 7 8`). Pages restarts at 1 but ignores the start-at-7 override;
  textutil restarts. No two readers agree and none matches the source. The same documents written as
  docx read correctly in LibreOffice and Pages. Not checked in Word.
- expected: `DOCS/CONVERSIONS.md` claims "lists (restarts and start numbers kept)" for `odt-to-rtf` and
  `docx-to-rtf`.
- fix: write `\listoverridecount1{\lfolevel\listoverridestartat\levelstartatN}` for every restart, 1
  included, or give each restarted list its own `\list` definition with `\levelstartatN` (the form
  LibreOffice writes and reads back correctly).

**M5. EPUB: prose inside a notes section is dropped**
- where: `src/io/html/reader.rs:71-73` and `:1147-1160` (everything in a `rearnotes`/`endnotes` section
  that is not a note is treated as markup)
- repro: `S convert W/repro/wasteland.epub - --to text` (IDPF sample of The Waste Land)
- observed: the heading `NOTES ON "THE WASTE LAND"`, Eliot's two introductory paragraphs (140 words) and
  the per-part headings inside the notes section are missing. pandoc keeps them.
- fix: drop only a heading or rule that directly precedes the notes when the section holds nothing else;
  pass other paragraphs through as body text.

**M6. Emphasis that CommonMark cannot open is written as literal asterisks**
- where: `src/io/markdown/writer.rs` (emphasis open/close), `src/io/html/reader.rs` (leading space kept
  inside the inline element; trailing space is already moved out)
- repro: `S convert W/repro/emphasis-space.html - --to markdown` gives `a* spaced* b and* lead* x`, which
  renders with the asterisks showing. `S convert W/repro/adjacent-runs.docx - --to markdown` gives
  `x*ital**both*****bold**y` and `caps text***~~all~~***`, which pandoc renders as literal `*`.
- expected: leading whitespace moved outside the delimiters as trailing whitespace is; for runs that
  touch a word or punctuation, a form that parses (for example `<em>`, or splitting at the boundary).

**M7. Pictures in LibreOffice-made RTF move to the end of Markdown and HTML output**
- where: `src/io/rtf/reader.rs:2454-2467` (every `\shp` picture becomes a floating object) with
  `src/document/markdown.rs:48-63` (floating objects are written after the body, sorted by position)
- repro: `S convert W/repro/lo-float.rtf - --to markdown`
- observed: all three pictures, including the two that sit in a text line, come after the last paragraph
  and in a different order (`image2, image6, text box, image4`). LibreOffice writes every picture as a
  `\shp`, so this is every picture in every RTF it saves. The same file to ODT loses them (H7).
- fix: the reader already leaves an `Inline::Anchor`; have the projection emit a floating picture at its
  anchor when it has one, and keep "after the body" for unanchored objects.

**M8. A hyperlink's fragment is dropped when it has both `r:id` and `w:anchor`**
- where: `src/io/docx/reader.rs:1187-1193`
- repro: `S convert W/repro/links.docx - --to markdown`
- observed: `http://pandoc.org/README.html`; pandoc gives `http://pandoc.org/README.html#synopsis`.
- fix: when both are present, append `#anchor` to the relationship target.

**M9. Word's horizontal line is lost in Markdown and HTML**
- where: `src/io/docx/reader.rs:3122` reads `v:rect o:hr="t"` as a rule border, but the Markdown projection
  (`src/document/markdown.rs`, `StyleKind` by style name only) does not emit it
- repro: `S convert W/repro/hr.docx - --to markdown` gives `before` / `after` with nothing between;
  `W/corpus/pd-master.docx` (pandoc writes rules this way) loses its `---`.
- expected: `***`. The ODT output keeps a bordered paragraph.
- fix: have the projection emit `Event::Rule` for an empty paragraph that carries the reader's rule border.

### Low

- **L1. Markdown to Pages: heading levels 3 to 6 all use "Heading 3", which reads back as level 1.**
  `S convert W/repro/headings.md h.pages` then back to Markdown gives `# ## # # # #`. Pages opens the file
  correctly; Apple's own Word export of it also gives Heading 3 outline level 0, so the level comes from
  the built-in template style. The writer could set the outline level on the styles it derives.
- **L2. Text to Markdown: two or more trailing spaces become a hard break.** `W/repro/trailing.txt`
  (`line one␣␣␣` / `line two`) renders with `<br>`; the note says text "reads as written".
- **L3. Cosmetic escapes in Markdown output.** A leading tab or space is written as `&#9;` or `&#32;`
  (LibreOffice and Word footnotes start with a tab or space after the mark: `[^1]: &#9;L45 footnote body.`;
  pandoc RTF list items: `- &#32;M09`). Headings from RTF and Pages carry redundant bold (`# **Title**`).
- **L4. Alt text LibreOffice stores in `wp:docPr title` is not read** (`src/io/docx/reader.rs:2467` reads
  `descr` only): `W/corpus/lo-master.docx` gives `![](image1.png)` where the ODT gives `![L52 alt]`.
- **L5. HTML reader table details.** A row with more cells than the header keeps them in Markdown, where
  GFM renderers drop them; `<caption>` is written as a paragraph with no blank line before the table;
  `<ol reversed>` and `<li value>` are ignored.
- **L6. HTML output has no `colspan`/`rowspan`.** docx/odt/rtf to html writes merged cells as empty cells
  (LibreOffice's HTML of the same file keeps the spans). The path note does not list it as a loss.
- **L7. EPUB writer and reader round trip.** Each quote paragraph is its own `<blockquote>` and nesting is
  shown only by margin, so `> >` reads back as `>`; table column alignment is written as CSS and not read
  back. LibreOffice-made EPUB footnotes read as `1L45 footnote body.` (its back-link number is kept).
- **L8. Pages to text.** A cross-reference prints its target id (`(#2B0703D4-8312-...)`) and the
  page-count field is empty (`The page-count field:  page(s).`; Apple's export says 1).

### Documented losses seen (not bugs)

- Lists made by a paragraph style's own `numPr` ("List Bullet", "List Number") are not list items
  (`DOCS/formats/docx.md:102`). Seen on `W/repro/german_styled_lists.docx` and
  `dummy_item_after_list_item.docx`. Worth raising in priority: these are Word's built-in list styles.
- HTML `colspan`/`rowspan` become empty cells; underline, `sup`, `sub`, `dl`, CSS are not read
  (`DOCS/formats/html.md`).
- Text boxes follow the body in Markdown, HTML and text; a text box in ODT follows its paragraph.
- Markdown to Word: loose lists tighten, code language and link titles go, raw HTML is dropped, task
  markers become box characters.
- Endnotes become footnotes. Text to Word joins a paragraph's lines with spaces.
- EPUB style sheets are not read, so LibreOffice-made EPUB (all formatting in CSS classes, bullets as
  `<ol>`) reads as plain paragraphs and numbered lists.
- Internal links keep `#bookmark` targets with no bookmark in the output.

### Reference-tool quirks (not ours)

- LibreOffice's RTF export puts every list in one `\ls`, so restarts are already gone in `lo-master.rtf`.
- LibreOffice's docx export of the ODT renumbers the restarted list (6, 7); we reproduce the file faithfully.
- LibreOffice's text export omits footnote bodies and alt text; it cannot import EPUB.
- pandoc writes task lists in docx as two bullet lists with box glyphs, rules in RTF as dashes, lists in
  RTF as plain paragraphs, and no alt text in ODT.
- textutil writes no heading styles, drops links and writes list markers as text in docx, and writes no
  spans or start values in ODT.
- pandoc's EPUB reader keeps page-break numbers as text; ours drops them.
- Pages' template "Heading 3" has outline level 1 (see L1).
- Pages ignores `\listoverridestartat` in RTF.

## 3. Checked and fine

- All 105 conversions of 15 sources to docx, odt, rtf, epub, md, html, txt and pages ran under the guard
  with `status=ok`; for the 14 token-carrying sources every token is present in every output, in order
  (footnotes move to the end; the HTML `<title>` is not carried, and alt text only where the source file holds it).
- Every docx, odt and rtf output opens in LibreOffice. Against LibreOffice's view of the source, the
  docx/odt/rtf outputs of `lo-master` keep headings, bold, italic, underline, strikethrough, super- and
  subscript, links, nested bullets with their glyphs, letter-numbered sublists, merged cells (column and
  row spans), multi-paragraph cells, footnote and endnote, centred text, the page break, line break and tab.
- odt to docx and docx to odt keep continued lists (4, 5), restarts and start-at-7 exactly, in LibreOffice
  and in Pages.
- All 14 `.pages` outputs open in Pages.app and export from it; Apple's Word export of them has every
  token in order and the right list numbers, including continued and start-at lists.
- Pages fixtures to text agree with pandoc's and LibreOffice's reading of Apple's own Word exports on all
  28 (differences are URLs, comments and chart data we add).
- Markdown output: all 14 Markdown outputs re-parse with pandoc's GFM reader to the same structure as our
  own HTML output of the same source. Escaping of literal `*`, `_`, `#`, `1.`, `-`, `>`, `[x](y)`,
  backticks, `<tag>`, `&amp;`, `===`, `~~~` and link reference look-alikes is right.
- HTML output: all outputs are well formed (tag balance checked).
- EPUB output: mimetype first and stored, manifest complete, spine and nav valid, every XHTML part parses
  as XML, no broken references or duplicate ids, on all 13 outputs; pandoc reads them back with merged
  cells, footnotes, lists and images intact. Chapters split at the page break.
- Unicode (accents, typographic quotes, CJK, Hebrew, Arabic, emoji, maths) survives every path, including
  RTF as read by LibreOffice, textutil and Pages.
- 75 Word-made docx files (pandoc corpus): no crash; word-level text agrees with pandoc and LibreOffice
  except for the findings above. Footnotes, endnotes, tracked insertions and deletions, content controls,
  field hyperlinks, VML images, tables with spans, level overrides and sublist resets are right.
- Three real EPUB books (Moby-Dick 219k words, Children's Literature 55k, The Waste Land): text agrees
  with pandoc except M5; 50 of 50 rear notes become footnotes.
- ODT and RTF fixtures to text agree with LibreOffice except the nested table (H2).
- docx to html against LibreOffice's HTML of the same three files: same headings, list depth, table
  cells, links and inline formatting; only spans differ (L6).

## 4. Not covered

- Microsoft Word itself was not available: docx and RTF outputs were judged by LibreOffice, Pages, pandoc
  and textutil only. M4 in particular needs a look in Word.
- epubcheck was not run (not installed); the EPUB checks are my own structural ones plus pandoc.
- RTF written by Word, and docx written by Google Docs or Office 365, were not in the corpus.
- Headers, footers, comments, tracked changes, sections, columns and equations were only checked for
  text presence, not for fidelity in the rich formats.
- Importing our docx and RTF into Pages was done for four files only (scripted import is slow and left
  Pages unresponsive once; it was quit and restarted, no user document was open).
- Paths through PDF and through data formats (docx to csv and so on) are other audits' ground.
- Large documents and performance.
