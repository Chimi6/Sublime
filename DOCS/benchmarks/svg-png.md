# SVG -> PNG

**Latest** (2026-12-22, e5666b07): faster than resvg on all three inputs, in half the memory on the large ones; 1.2 MB over it on the smallest

## Purpose

Our SVG renderer (`src/io/svg`, `src/draw`) against the one Rust programs
use, for what it draws, how fast, and in how much memory.

## Reference

The `resvg` crate 0.49.0 with its own rasterizer (`tiny-skia`) and PNG
encoder, in `bench/src/pairs/svg_png.rs`, given the machine's fonts.

## Pass lines

Not slower, and no more memory, than resvg, on each input.

## Method

`bench/run.sh svg-png` (`bench/pairs/svg-png.sh`): a dense drawing of 5,000
curved shapes over 2000 by 2000, 200 cards with shadows and text over 1600
by 6000, and `bench/data/stock.svg` when present.

## Results, 2026-12-22

Commit e5666b07, Linux 7.2.7, i7-13700K. The load was 6.7, two cores of 24
taken by other work. Our PNG writer uses the cores it is given (16), resvg's
one. The stock file is the Ghostscript tiger.

| Target | Ours | resvg | Result |
|---|---|---|---|
| dense: time (s) | 0.828 | 1.006 | PASS |
| dense: peak memory (MB) | 27.6 | 55.0 | PASS |
| cards: time (s) | 0.961 | 1.221 | PASS |
| cards: peak memory (MB) | 39.8 | 83.8 | PASS |
| stock: time (s) | 0.0232 | 0.0257 | PASS |
| stock: peak memory (MB) | 16.4 | 15.2 | FAIL |

## CPU time of the drawing alone, 2026-12-22

User time of one drawing, the mean of 20 in one process, 1024 pixels wide, no
PNG written on either side, both ending in straight RGBA.

| Drawing | Ours (ms) | resvg (ms) |
|---|---|---|
| Ghostscript tiger | 15.5 | 11.5 |
| Tux (blurs) | 47 | 104.5 |
| USA counties (1.2 MB of paths) | 49.5 | 41 |
| Normal distribution chart (text) | 6 | 5 |
| A small logo (Figma's) | 4.5 | 2 |
| A logo of ten wide blurs (Antigravity's) | 38 | 1,838.5 |

A nearly empty drawing costs us about twice resvg's time: a canvas of floats is
cleared and turned into bytes whatever is on it, about 3 ms a megapixel. Ours
holds the display list and a band of 4 MB, not the canvas.

## Fidelity, 2026-12-22

A pixel counts as different when a channel (premultiplied) is off by more
than 24 of 255 from the reference's pixel there and from its eight
neighbours. Drawn 1024 pixels wide or larger; the suite at its own images'
size, in its own fonts.

| Files | Count | At most 0.3% of pixels differ | At most 1% | At most 5% |
|---|---|---|---|---|
| Logos (gilbarbara/logos) | 2,097 | 1,972 | 2,096 | 2,097 |
| Icon themes (a random 750 of `/usr/share/icons`) | 750 | 740 | 750 | 750 |
| Wikimedia illustrations and charts | 35 | 22 | 28 | 34 |
| resvg's test suite, against its images | 1,850 | 1,543 | 1,643 | 1,781 |

Of the two that could not be drawn in the suite, both have a size of zero or
less, which is refused. The rest that differ most are pictures linked by file
(not opened here), vertical text, colour fonts, `tref`, filter inputs SVG 2
dropped, and cycles of references; and a few where Chrome draws as we do.

Of the seven Wikimedia files over 1%, five differ in the font that stands in for
one that is not installed (Arial, Verdana, Nimbus Sans), one (a periodic table)
in the edges of letters a few pixels high, and the Inkscape logo is drawn by resvg without its highlights and by Chrome as we do.
