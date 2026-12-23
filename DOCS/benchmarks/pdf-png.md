# PDF -> PNG

**Latest** (2026-12-23, 38c6622a): to PNG 5 to 9 times as fast as pdftoppm, whose PNG writer has one core; drawing alone about level with it on text and half as fast on a large JPEG; less memory on all three

## Purpose

Our PDF page renderer (`src/io/pdf/render`, `src/draw`) against the ones
people have: how close its pages are, how fast, and in how much memory.

## Reference

Poppler's `pdftoppm` 26.01.0 for speed and memory; for the pages, Poppler and
MuPDF (PyMuPDF), which are written apart from each other.

## Pass lines

Not slower than pdftoppm to PNG, and no more memory.

## Method

`bench/run.sh pdf-png` (`bench/pairs/pdf-png.sh`), every page of each: this
repository's changelog as a PDF of our own (89 pages of text at 150 dots an
inch); a page that is one JPEG of 15 megapixels, drawn at half its size; and
`bench/data/stock.pdf`, here a 14-page paper of two columns with figures
(pdf.js's `tracemonkey.pdf`). PPM is the drawing with next to no writing; our
PNG writer uses the cores it is given, pdftoppm's one.

## Results, 2026-12-23

Commit 38c6622a, Linux 7.2.7, i7-13700K, the machine in use (load 6 of 24
threads; the time of the first row moved between 1.7 and 2.1 s for us and 1.5
and 3.7 s for pdftoppm from one run of the script to the next, so read the PPM
rows as level).

| Target | Ours | pdftoppm | Result |
|---|---|---|---|
| text to PNG: time (s) | 1.63 | 15.39 | PASS |
| text to PNG: peak memory (MB) | 22.1 | 29.4 | PASS |
| text to PPM: time (s) | 2.08 | 3.70 | PASS |
| picture to PNG: time (s) | 0.198 | 0.989 | PASS |
| picture to PNG: peak memory (MB) | 38.4 | 41.3 | PASS |
| picture to PPM: time (s) | 0.189 | 0.097 | FAIL |
| paper to PNG: time (s) | 0.521 | 3.315 | PASS |
| paper to PNG: peak memory (MB) | 26.3 | 28.3 | PASS |
| paper to PPM: time (s) | 0.593 | 0.604 | PASS |

pdftoppm's JPEG decoder is libjpeg-turbo, with vector code; ours decodes the
whole picture and shrinks it. Decoding at half size would halve that row.

## Fidelity, 2026-12-23

Each page drawn at 100 dots an inch by us, by `pdftoppm -cropbox`, and by
MuPDF; the first three pages of each file. A pixel counts as different when a
channel is off by more than 32 of 255, and a page is judged against whichever
of the two it is nearer to. The last column is how the two compare with each
other: what one renderer more has a right to differ by.

| Files | Count | Pages | At most 1% of pixels differ | At most 3% | Poppler against MuPDF, 1% and 3% |
|---|---|---|---|---|---|
| Real files of one person's machine | 220 | 364 | 54.4% | 80.5% | 33.3%, 59.2% |
| pdf.js's test files | 1,133 | 1,252 | 63.6% | 78.8% | 52.8%, 64.6% |
| Written by us from the repository's fixtures and docs | 90 | 147 | 37.4% | 46.9% | 16.3%, 26.5% |

Nearly all of that is the edges of small letters, which each renderer sets on
other fractions of a pixel (and Poppler and MuPDF draw the standard fonts from
the URW fonts, we from Liberation). With each difference taken as the mean of
the 3 by 3 pixels around it, what is left is shapes, colours and places:

| Files | At most 1% | At most 3% | Poppler against MuPDF |
|---|---|---|---|
| Real files | 96.7% | 99.7% | 56.7%, 81.3% |
| pdf.js's test files | 80.9% | 91.3% | 55.3%, 67.9% |
| Written by us | 55.8% | 98.6% | 27.2%, 63.3% |

About sixty of the worst were looked at, and what common files hit was mended.
What is left there: pages a few letters small, where one glyph's edge is a
percent; a field or mark without an appearance; fonts not in the file, for
which each renderer has its own stand-in; and pages where the two others are
wrong (JBIG2 refinement, JPEG 2000 with odd channels, clips pending over a
pattern). Twenty of pdf.js's files are refused: ten ask for a password, and
the rest hold no page that can be found or are larger than is drawn.

### Thin rules, 2026-12-23

Rules thinner than a pixel were drawn as pale as they are thin, as MuPDF
draws them. Poppler, Acrobat and Chrome give them a pixel. A rule of black at
100 dots an inch, a mean of six places (the ink of a line is 1.00 when it adds
up to one solid pixel across; a peak of 1.00 is a solid pixel):

| Rule | Poppler: ink, peak | MuPDF | Before | Now |
|---|---|---|---|---|
| line, 0.1 pt | 1.00, 1.00 | 0.21, 0.21 | 0.14, 0.14 | 1.00, 1.00 |
| line, 0.25 pt | 1.00, 1.00 | 0.34, 0.32 | 0.35, 0.33 | 1.00, 1.00 |
| line, 0.5 pt | 1.00, 1.00 | 0.69, 0.57 | 0.69, 0.57 | 1.00, 1.00 |
| filled rectangle, 0.25 pt | 1.00, 1.00 | 0.34, 0.31 | 0.35, 0.30 | 1.00, 1.00 |
| rectangles, many in one path, 0.25 pt | 0.47, 0.43 | 0.34, 0.31 | 0.35, 0.30 | 0.35, 0.30 |

The comparison above again, before (e8a2bba6) and after, on the PDFs at hand:
34 of this system's (`/usr/share`, 58 pages), 90 of the repository's (105) and
141 written by us (231). Share of pages of which at most 1% and 3% of the
pixels differ from Poppler's, and the mean share that does:

| Files | Before | Now | 3 by 3 means, before | 3 by 3 means, now |
|---|---|---|---|---|
| System | 46.6%, 72.4%; 2.167% | 46.6%, 72.4%; 2.076% | 69.0%, 91.4%; 0.933% | 72.4%, 93.1%; 0.886% |
| Repository | 42.9%, 68.6%; 7.046% | 45.7%, 68.6%; 7.028% | 92.4%, 96.2%; 2.586% | 92.4%, 96.2%; 2.586% |
| Written by us | 14.7%, 40.7%; 4.267% | 17.7%, 44.2%; 3.945% | 36.8%, 78.4%; 1.851% | 36.8%, 78.4%; 1.846% |

Of the pages that changed 121 are nearer Poppler's and 2 farther (by 0.04% of
their pixels). From MuPDF, whose thin rules stay pale, every set is a
little farther (means of 1.041% to 1.152%, 3.131% to 3.150%, 2.985% to
3.313%), and so is the measure of the tables above, the nearer of the two
(1.041% to 1.101%, 1.749% to 1.763%, 2.985% to 3.226%): that is the choice
made, not a gain. Chrome and Acrobat were not run.

No SVG changed: 263 (this system's icons and the fixtures) are the same to
the byte.

No SVG changed with what `src/draw` gained: 260 icons are the same to the byte
as 1.8.0 draws them. (The strokes fixed since then differ, on purpose.)

2,500 of the smaller files, damaged at random, end cleanly but for one, whose
JPEG overflows a sum in a debug build (in a release it wraps, as before).

## History

| Date | Commit | Text to PPM (s) | Text to PNG (s) | Memory (MB) |
|---|---|---|---|---|
| 2026-12-23 | 38c6622a | 2.08 | 1.63 | 22.1 |
