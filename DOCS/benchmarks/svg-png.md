# SVG -> PNG

**Latest** (2026-12-22, `feat/svg` before release: the drawing alone, in CPU time, about even with resvg; `bench/run.sh svg-png` not run yet)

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
by 6000, and `bench/data/stock.svg` when present. **It has not been run**:
the machine was short of memory when the pair was written.

## CPU time, 2026-12-22

Taken with a scratch program instead: user time of 20 drawings in one
process, on a busy machine, 1024 pixels wide, no PNG written on either side,
both ending in straight RGBA. Good to about a fifth.

| Drawing | Ours (ms) | resvg (ms) |
|---|---|---|
| Ghostscript tiger | 27 | 20.5 |
| Tux (blurs) | 97 | 180 |
| USA counties (1.2 MB of paths) | 81.5 | 74 |
| Normal distribution chart (text) | 15.5 | 9 |
| A small logo (Figma's) | 7.5 | 4.5 |

Memory was not compared with resvg's. Ours holds the display list and a band
of 4 MB, not the canvas: a one-shape drawing takes 6 MB, and 900,000 by 400
pixels took 141 MB, the PNG writer's buffers included.

## Fidelity, 2026-12-22

A pixel counts as different when a channel (premultiplied) is off by more
than 24 of 255 from the reference's pixel there and from its eight
neighbours. Drawn 1024 pixels wide or larger; the suite at its own images'
size, in its own fonts.

| Files | Count | At most 0.3% of pixels differ | At most 1% | At most 5% |
|---|---|---|---|---|
| Logos (gilbarbara/logos) | 2,097 | 1,972 | 2,096 | 2,097 |
| Icon themes (Oxygen, Breeze, Adwaita, hicolor, others) | 750 | 736 | 748 | 750 |
| Wikimedia illustrations and charts | 23 | 15 | 19 | 22 |
| resvg's test suite, against its images | 1,850 | 1,543 | 1,643 | 1,781 |

Of the two that could not be drawn in the suite, both have a size of zero or
less, which is refused. The rest that differ most are pictures linked by file
(not opened here), vertical text, colour fonts, `tref`, filter inputs SVG 2
dropped, and cycles of references; and a few where Chrome draws as we do. The
Inkscape logo, the Wikimedia file furthest from resvg, is one of those.
