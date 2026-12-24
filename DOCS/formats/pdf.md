# PDF

The Portable Document Format. Sublime writes PDFs of images (a page of
each image, at the image's own size) and reads a page's image back out
(`src/io/pdf`), and reads its text as plain text, Markdown, HTML, and
Word, and writes PDF from Markdown, HTML, text, Word, and Pages, in the
standard fonts with the machine's own fonts embedded for other scripts,
with the documents' pictures. It draws pages as pictures (How a page is
drawn), into every image format and, in the browser, for a viewer.

## Status

- Every image format to `pdf`: shipped, lossless. A JPEG goes in as it
  is (`/DCTDecode`, its bytes unchanged); every other image is deflated
  with PNG predictors, its alpha a soft mask.
- `sublime convert a.png b.jpg c.tif scan.pdf`: three or more
  positionals, the last a `.pdf`, no `--to`: the images merge into one
  PDF in the order given, a page each. Anything other than an image is
  refused before a byte is written, and the PDF appears only when every
  page is in (a `.part` file renamed into place).
- `pdf` to every image format: shipped, lossy. The page is drawn at 150
  dots an inch, or as `--dpi`, `--width`, `--height`, `--fit` or
  `--scale` ask; the first page, the one `--page N` names, or those
  `--pages 1-3,7,9-` (or `all`) name, a file each (`pages.png` becomes
  `pages/page-1.png` and on). A page that is one picture set over the
  whole of it (a scan, or an image made a PDF; upright, turned by
  quarters or mirrored) and nothing else keeps
  that picture's own pixels when no size is asked, and into JPEG the
  bytes of a plain JPEG.
- Encrypted files (the standard handler, RC4 and AES, 40 to 256 bits)
  open when they ask for no password, for every conversion; one that asks
  for a password is refused, saying so.
- `pdf` to `text`: shipped, lossy. Every page (or `--page N`), laid out
  as pdftotext lays it out without `-layout`: a line per line of the
  page, a blank line between blocks, a form feed after each page. A page
  that draws no text (a scan) is reported, not failed. A word
  hyphenated across a line end joins, as pdftotext joins it.
- `pdf` to `markdown`, `html`, and `docx`: shipped, lossy. The text as
  structure (`src/io/pdf/markdown.rs`): the most common size is the
  body; blocks of up to three lines set at least 15% larger are
  headings, a level per larger size (three at most); a block of up to
  two lines, all bold, at most 80 characters and not ending like a
  sentence, is a heading below those; a line starting with a bullet or
  `1.`/`1)` starts a list item, inside a block too when the bullet is a
  round or square one, or the line is indented from the one above or
  follows a sentence's end; a lone character in bold is no heading; a paragraph's lines join; a block that is
  only a page number is dropped.

Oracles: `tests/pdf_write.rs` (every cross-reference offset lands on its
object; each image inflates and un-predicts to the source's pixels, the
alpha to the soft mask; a JPEG is embedded byte for byte), `tests/cli.rs`
(a merge holds a page per input), and `tests/pdf_read.rs`: all 24
fixtures (Pillow's JPEG and palette PDFs; ImageMagick's Zip, LZW, RLE,
and uncompressed ones; Ghostscript's rewrites with object streams, a
cross-reference stream, and inline images; and files built here for
pages, forms, 16-bit, Decode, ASCII85 over Flate, CMYK, 4-bit palettes,
stencil masks, and a broken cross-reference table) open to their
page's image; our PDFs read back to their images; all 6 unsupported or
broken files are refused. poppler's `pdfimages` extracts the same
pixels from our PDFs, and `pdfinfo` reads their pages.

## What the writer does

| Part | Written |
|---|---|
| Header | `%PDF-1.7` and a binary comment line |
| Pages | one per image at its physical size: `/MediaBox [0 0 w h]` with w = pixels × 72 / pixels per inch, from the resolution the image records (PNG `pHYs` in metres, JPEG JFIF in inches or centimetres, TIFF `XResolution` and `ResolutionUnit`, BMP pixels per metre); a point per pixel when it records none or an implausible one (outside 1 to 10,000 per inch). Content `q w 0 0 h 0 0 cm /Im0 Do Q` |
| Pixels | `/FlateDecode` with `/DecodeParms << /Predictor 15 >>`: the rows filtered as our PNG writer filters them; `/DeviceGray` or `/DeviceRGB`, 8 bits |
| Alpha | an `/SMask` gray image, compressed in memory while the color streams |
| JPEG | the file itself; gray, RGB, or CMYK from its frame header, `/Decode [1 0 1 0 1 0 1 0]` for Adobe's inverted CMYK |
| Structure | objects in file order, offsets recorded; a stream's `/Length` an indirect object written after it, so no stream is held; the page tree, the catalog, a cross-reference table, the trailer |

`--effort max` deflates the content streams, fonts, and non-JPEG images
three ways and keeps the smallest: 2.5 to 3% smaller on long documents
and image pages in 1.3 to 2 times the time (JPEGs are embedded as they
are at any effort). Fast is the same as balanced (deflate's default is near the fast end already: a shorter search saved under a tenth of the time for 1 to 4% more bytes).


## What the document writer does

| Part | Handling |
|---|---|
| Input | any reader's Markdown event stream (markdown, html, text directly; docx and pages through the document model) |
| Page | US Letter, one-inch margins; a page is written when the next line would pass the bottom margin, so one page is held |
| Fonts | the base-14 Helvetica, Helvetica-Bold, -Oblique, -BoldOblique, Courier, Courier-Bold, WinAnsi, not embedded; widths from their AFM metrics. A character outside WinAnsi is set in a font installed on the machine that has it (`src/io/font/system.rs`: broad sans serifs first, then the Japanese fonts (Hiragino Kaku Gothic, Noto Sans CJK, Source Han Sans, Yu Gothic, Meiryo, MS Gothic) and one per script, symbols, the large CJK fallbacks, then every other font, each probed by its character map alone), embedded as a subset (Type0, Identity-H, a CIDFontType2 over a TrueType program, or a CIDFontType0 over a CID-keyed CFF program (`FontFile3 /CIDFontType0C`, `src/io/font/cff.rs`: unused glyphs and subroutines blanked in place, each glyph's CID its id), holding only the glyphs used, with `/W` widths and a ToUnicode map). Fonts a caller supplies (`ConvertOptions::fonts`) are searched first, in the order given: the WebAssembly module, where nothing is installed, has only these, added by the host with `addFont` (`wasm/README.md`). `--font file.ttf` (or `ConvertOptions::font`) sets all body text in that font instead, code staying in Courier; the module has no such option. Fonts with TrueType outlines and CID-keyed CFF ones (every CJK `.otf`/`.ttc`) are embedded; name-keyed CFF fonts (Latin `.otf`) are not, and a character no embeddable font has is `?` and reported: one loss with the count, each script's share by Unicode block (`src/io/font/script.rs`), and the first twelve distinct characters, and an `uncovered_characters` event with the same as data |
| Text | paragraphs 11/15 pt, broken first fit on real widths (a word wider than the line is split by characters; Japanese breaks between characters, kept from starting a line with closing brackets, punctuation, small kana, or the long-vowel mark, and from ending one with an opening bracket: kinsoku); headings 20, 16, 13 pt bold (4 to 6 at 11), kept with the two lines after them; soft breaks are spaces, hard breaks end the line |
| Inline | bold, italic, and code change the font; links are blue and carry a URI annotation over each piece; footnote references as `[n]`; task markers as `[x]`/`[ ]` |
| Blocks | lists indented 18 pt a level with `•` or `n.`, tight ones close; block quotes indented 16 pt with a gray bar; code 9.5 pt Courier on a gray band, lines kept, long ones wrapped; rules; tables sized from their content (natural widths when they fit, else the longest word plus a share of the rest, else a character's width plus a share by the longest word, words broken by characters; a table of more columns than a character each fits is set as lines of text, cells between bars), cells wrapped and aligned, header bold, a grid, rows kept whole across pages (a row taller than a page breaks between its lines) |
| Images | each picture a block of its own at its size, scaled down to the text width and the page, on a new page when it does not fit: Word, Pages, and RTF pictures from the document, at the size it shows each (a picture shown twice at two sizes takes each); Markdown and HTML pictures by path from the input's folder (on the command line; `ConvertOptions::base`) or by `data:` URI, at their recorded resolution or 96 pixels to the inch. A JPEG is embedded unchanged (`/DCTDecode`); PNG, WebP, BMP, TIFF, QOI, and ICO are read whole first (a picture that fails leaves nothing behind) and deflated with PNG predictors, alpha as a soft mask. A picture not found, unreadable, in a table cell, or by web address (not fetched) keeps its alt text in brackets, and is counted |
| Document | the first heading is the `/Title` in the information dictionary, `/Producer` Sublime |

The font reader (`src/io/font`): table directories of fonts and
collections, cmap formats 4 and 12, hmtx, head, hhea, maxp, OS/2, post,
name; subsets follow composite glyphs, keep every glyph at its own id
(no renumbering), and keep cvt, fpgm, and prep for hinting; tests on
Droid Sans (`tests/fixtures/fonts`, Apache-2.0) check the map, the
advances, a subset's kept and emptied glyphs, and its checksums.

Oracle: `tests/to_pdf.rs`: a Markdown document set as PDF reads back
through our PDF reader as the identical Markdown; tables taller or
wider than the page (a 1,500-word cell, 14 and 40 columns) keep every
line inside the margins and every character; a 40-section document
fills over ten pages, keeps every word in order, and every line lies
inside the margins; a link is a URI annotation; a character outside
WinAnsi that no font has reads as `?` and is reported with its count,
script, and a sample; fonts a caller supplies (`ConvertOptions::fonts`,
the WebAssembly module's `addFont`) set Cyrillic and Japanese where
nothing is installed; a font given with `--font` is
subset and embedded (Greek and Cyrillic read back as written, the file
under a quarter of the font); HTML, text, Word, and Pages all reach
PDF; a Pages document's three pictures are set at their sizes, and a
Markdown document's JPEG by path (embedded unchanged) and PNG by `data:`
URI (with its alpha), a missing one keeping its alt text. Greek, Cyrillic, Hebrew, Arabic, Chinese, Japanese, Hindi, Thai,
and symbols set from this machine's fonts read back through pdftotext
as written. Every
Pages and Word fixture converts, and poppler's pdfinfo, pdftotext, and
pdftoppm read and render each without an error.

## How a page is drawn

`src/io/pdf/render` runs a page's content into the display list
`src/draw` draws (the same that draws SVG), a band of rows at a time, on
white paper. `OpenPdf` keeps a file open (its cross references, fonts,
colour spaces and small pictures), so that pages follow one another
without reading it again; `PageDrawing` is a page under way and can be
dropped between two bands.

| Part | Drawn |
|---|---|
| Page | the crop box within the media box, `/Rotate`, `/UserUnit`; content streams joined; damaged streams as far as they go |
| Paths | fills (both rules), strokes with caps, joins, miter limits and dashes, clips; a line thinner than a pixel, or a shape of no width, is a pixel wide, and one along the rows or columns, or a lone upright rectangle thinner than a pixel, is a whole pixel in its full colour (as Poppler sets the rules of tables and forms; several rectangles in one path, and the outlines of letters, keep their width). A clip that is an upright rectangle is whole pixels, as other viewers have it |
| Colour | DeviceGray, DeviceRGB, DeviceCMYK (mixed between the sixteen colours solid inks make, as Poppler does), CalGray, CalRGB, Lab, ICCBased (gray and matrix profiles, and tables: `mft1`, `mft2`, `mAB`), Indexed, Separation and DeviceN through their tint functions (types 0, 2, 3, 4) |
| Text | the fonts in the file: TrueType, OpenType, CFF (by name and by CID), Type 1, Type 3; codes to glyphs by encoding, glyph names, character maps, CMaps and `/CIDToGIDMap`; every rendering mode, clipping ones included; vertical writing with `/W2` |
| Text whose font is not in the file | the 14 standard fonts, Arial, Times New Roman and Courier New from outlines in the program (Liberation and DejaVu, `standard.bin`), the same everywhere; another font by its name among those given and installed, else the standard one most like it, squeezed to the file's widths; a character those lack from any font that has it. Reported by the font's name |
| Images | Flate, LZW, RunLength, JPEG (gray, RGB, CMYK, YCCK), JPEG 2000, JBIG2, CCITT fax; 1 to 16 bits, `/Decode`, soft masks with `/Matte`, stencils, colour keys, inline images. Shrunk by the mean of the area each pixel covers as the rows come, so a large scan is never held whole; enlarged smoothly, or as squares from four times on; an upright image is set on whole pixels, so strips meet |
| Forms, groups | form XObjects; transparency groups, isolated or not, with opacity, all sixteen blend modes, and soft masks by alpha or luminosity with a backdrop and a transfer function |
| Shadings, patterns | function-based, axial, radial, free and lattice triangle meshes, Coons and tensor patches; tiling patterns, coloured or not, copied while few cells show and drawn once as pixels when many do |
| Layers | as the default configuration has them on or off, with membership policies and expressions |
| Annotations, fields | their normal appearances; without one, highlights, underlines, strike-outs, lines, shapes and ink by their own entries, and a field's one line of text |

Not drawn as the file has it, and reported by name: fonts drawn in
another; characters no font has; knockout groups (drawn as plain ones);
annotations and fields without an appearance beyond those above; images
that cannot be read or whose data breaks off; JPEG 2000 with packed packet
headers and JBIG2 dictionaries that go on with another's contexts;
PostScript. Not simulated and not reported, as in other viewers: overprint,
halftones, rendering intents, black point compensation, font hinting.

Limits, all counted (`src/limits.rs`): 400 megapixels and 2^20 a side; the
drawing work and layers SVG has; 50 megapixels of pictures; 1.5 million
things painted; 5 million operators, forms counting for 32; forms, patterns
and glyphs 24 deep.

The JPEG 2000 reader stops at the size nearest above what is drawn. The
fixtures in `tests/fixtures/pdf/render` (`scripts/gen-pdf-render-fixtures.py`)
hold a known picture in each coding and under each cipher;
`tests/pdf_render.rs` checks them and the rest by pixels worked out by
hand. `DOCS/benchmarks/pdf-png.md` has the comparison with Poppler and
MuPDF over 1,443 files, the speed and the memory.

## What the reader does

| Part | Read |
|---|---|
| Structure | cross-reference tables and streams, every revision (`/Prev`, `/XRefStm`), object streams; a file whose cross references are broken is rebuilt by scanning for its objects |
| Objects | numbers, strings (literal and hex), names with `#` escapes, arrays, dictionaries, references, streams whose `/Length` is missing or wrong |
| Filters | Flate (with PNG and TIFF predictors), LZW (early change or not), ASCIIHex, ASCII85, RunLength, in chains; DCT to the JPEG reader |
| Images | the page's image XObjects, those inside forms it uses, and inline images (`BI` ... `ID` ... `EI`); the largest is read |
| Color | DeviceGray, DeviceRGB, DeviceCMYK (converted as Pillow converts), CalGray, CalRGB, ICCBased (by its component count), Indexed over any of them (palette string or stream); 1, 2, 4, 8, and 16 bits (16 by the high byte); `/Decode` arrays; stencil masks (`/ImageMask`); `/SMask` as alpha |

The file is held (its cross references are at the end). An image under
a lone Flate filter, or none, streams: rows are inflated, their
predictor undone, and their samples turned into pixels one row at a
time, the soft mask alongside, so a page reads in about the file's size
plus a few rows. JPEG images and other filter chains decode whole
first.

Hostile files are bounded: a stream's filters stop at 512 MiB (every
stage of a chain counted), lookups that lead back to themselves (a
`/Length` or an object stream that refers to itself) stop after 16
levels, an Indexed color space over Indexed is refused, and an image
wider or taller than 2^20 pixels or over 2 GiB as RGB is refused.

## What the text reader does

| Part | Handling |
|---|---|
| Content | `src/io/pdf/content.rs` runs the page's content: `q`/`Q`/`cm`, `BT`/`ET`, `Tc Tw Tz TL Tf Ts`, `Td TD Tm T*`, `Tj TJ ' "` (TJ offsets move the text position), form XObjects with their matrix and resources (8 deep), inline images skipped. Each shown code becomes a glyph placed in page space with its size there |
| Fonts | `src/io/pdf/font.rs`: a composite (Type0) font's code lengths from its encoding CMap: `Identity-H`/`-V` (two bytes, the CID), the Unicode CMaps (`Uni*-UCS2`, `-UTF16`, `-UTF8`, `-UTF32`, for every CJK collection), Shift_JIS (`*RKSJ*`), EUC-JP (`EUC-H`/`-V`), JIS (`H`/`V`), and an embedded CMap's code-space ranges and CID mappings (with `usecmap`); a simple font's codes are one byte each, whatever code space its ToUnicode map states (Adobe's tools write a two-byte one). Unicode from ToUnicode (bfchar, bfrange with strings or arrays); else, for a composite font, the code itself for a Unicode CMap, the Shift_JIS, EUC-JP, or JIS bytes decoded (`src/io/cjk`, WHATWG's JIS X 0208 index), or the CID through Adobe-Japan1 (Adobe's CID to Unicode table) when the CID font's `/CIDSystemInfo` is Japan1, as the Mac writes Hiragino without a ToUnicode map; else a simple font's encoding: Standard, WinAnsi, MacRoman, or its built-in one (an embedded Type 1 program's `/Encoding` array, a Type 1C program's encoding and charset, else the Symbol and Zapf Dingbats tables by name), with `/Differences` names through the glyph list, `uniXXXX`, `uXXXX`, a `.suffix` dropped, and ligatures (fi, fl, ff, ffi, ffl) spelled out. Widths from `/Widths` with `/FirstChar` and `/MissingWidth`, CID `/W` and `/DW`, Type3 `/FontMatrix`, and the Core 14 AFM widths for base fonts without `/Widths` (`src/io/pdf/tables.rs`, generated by `scripts/gen-pdf-tables.py`); a CID font's `/W` by CID, a code whose CID the encoding does not say (Shift_JIS, Unicode CMaps) half or full width by its character. CJK radicals and strokes a ToUnicode map gives read as the ideographs they stand for (Unicode's equivalents). Marked content with `/ActualText` reads as that text in place of its glyphs, spanning all of them |
| Layout | `src/io/pdf/text.rs`: glyphs on one baseline (within half their size) are a line; a gap over 0.15 of the size (from the furthest the line has reached, so a mark set back over its letter opens none) is a word break unless a space is already there; runs of spaces collapse. A line of another size or weight starts a block, and so does one further below the last than 1.6 sizes and than the page's line spacing, the smallest drop between lines that happens twice (so a font whose glyph units are not the usual em, which Ghostscript's rewrites of CID fonts make, still groups right; not the most common drop, which on a page of short paragraphs or list items is the paragraph spacing). Reading order is drawing order. Vertical writing is read by column: a vertical font's glyphs advance down the page, and Japanese characters set one under another in one column (as the Mac places them) continue a line; columns side by side make a block, in drawing order (right to left) |

Oracle: `tests/pdf_text.rs` against pdftotext on every fixture in
`tests/fixtures/pdf-text` (PyMuPDF's base-14 and embedded TrueType
Identity-H files, an HTML story with headings and lists, two columns,
several pages and a text-less one; Ghostscript's Type 1 re-encoded to
Latin-1 and its rewrites of three of the others; and a hand-built file
for TJ kerning without spaces, `'`, `"`, `Tz`, rise, `cm` scaling,
ToUnicode ligatures, a form XObject, hex strings, and WinAnsi's upper
range; a one-byte font whose ToUnicode states a two-byte code space, as
Adobe writes it; a ligature drawn as two glyphs under `/ActualText`; an
embedded Type 1 program's built-in encoding giving bullets and arrows,
as pdfTeX writes CMSY10): the same lines page by page, whitespace collapsed; one fixture
compared word by word where pdftotext breaks a bullet onto its own
line (the reason is in the test). `tests/pdf_markdown.rs`: the story
and a hand-laid report read as the Markdown they were made from
(headings at three levels, lists, a joined hyphenation, dropped page
numbers), HTML carries them, and the Word file reads back to the same
Markdown.

## Known deviations

- Writing: a picture is a block of its own (one inline with text breaks
  the line around it), its crop is not applied, and a floating one sits
  where it is anchored, not beside the text; pictures in table cells
  show their alt text; no hyphenation, page numbers,
  headers, or footers. Complex scripts are set glyph by glyph in logical
  order: Hebrew and Arabic read left to right (no bidirectional
  reordering), Arabic letters take their isolated forms, and Indic
  conjuncts are not formed (no shaping). Name-keyed CFF fonts (Latin
  `.otf`) are not embedded; another installed font is used when one
  covers the text. Japanese is set horizontally only (no vertical
  writing), and bold Japanese in the regular weight (one face per font
  file). A tab in running text is a space. With `--font`, bold and italic body text is set in the one font
  given.

- WebP, QOI, TGA, Netpbm, and ICO record no resolution a page could use (WebP's lives in EXIF, which is not read), so their pages are a point per pixel.
- Text is read in drawing order: a page that draws its columns or
  boxes out of reading order reads out of order (pdftotext reorders by
  blocks). Rotated text is read glyph by glyph in drawing order and
  reported. A Type0 font with neither ToUnicode nor a collection with a
  table here (Adobe-Japan1 only: not GB1, CNS1, or Korea1) has only glyph
  ids and reads as nothing, unless its CMap is a Unicode one. A ToUnicode
  map is taken as written: the Mac's Osaka maps its full-width digits to
  ASCII ones, which read as ASCII (poppler reads them full width from the
  font program).
- Structure is guessed from type: bold or italic inside a line, tables,
  links, and footnotes are not read; a paragraph that runs across a
  page break is two paragraphs; running headers other than page numbers
  stay in the text.
- Not read: encrypted files (even with an empty password), JPEG 2000,
  CCITT fax and JBIG2 images (common for black-and-white scans),
  Separation, DeviceN, and Lab color, and a PDF's vector drawing. An image is taken as stored: the page's transformation
  (scaling, rotation, placement) is not applied.
