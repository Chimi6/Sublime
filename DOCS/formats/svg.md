# SVG

Scalable Vector Graphics: shapes, text, and effects described in XML. A
raster image is asked of it, so Sublime draws it, with its own renderer:
`svg` (and gzip-compressed `svgz`) to every image format, PDF and HEIC
included. The other way, a raster picture is traced into a drawing: a
guess at the shapes it was made from (below, "Tracing a picture").

SVG is a family of its own (`svg`, which turns `images` on): with its
fonts, text and filters the renderer is over half the size of all the raster
codecs together, and a page that converts photos has no use for it.

## Status

- Drawn: paths and every basic shape; fills and strokes (caps, joins with
  `miter-clip`, dashes, `pathLength`, `paint-order`); solid colours,
  linear and radial gradients (focal point and radius, spread, units,
  `href` templates, linearRGB), patterns; markers; opacity, `clip-path`,
  `mask`, `mix-blend-mode`, `isolation`; `use`, `symbol`, nested `svg`,
  `switch`; `context-fill` and `context-stroke`; all of the filter
  primitives of SVG 1.1 and the CSS filter functions; text (below);
  pictures inside the file (`data:` URLs), raster or SVG.
- CSS: `<style>` sheets and `style` attributes with type, class, id,
  attribute, child, descendant, `:first-child` and `:last-child`
  selectors, `!important`, `@media` for a light screen, `var()` and
  `light-dark()`. Geometry can be set by CSS, as in SVG 2.
- Size: the drawing's own, or `--width`, `--height`, `--fit` and
  `--scale`, for which it is drawn anew at that size from the vectors,
  never drawn once and resized. Into ICO it is drawn at the largest size
  the icon holds.

## What is reported and not drawn

Each of these is a loss by name when it is found:

- Pictures, stylesheets and `use` targets named by file or address. Nothing
  a file names is opened or fetched, on any platform.
- Scripts (never run) and animations (drawn as they stand before they
  start).
- `foreignObject` (HTML), video, audio, `flowRoot`.
- Colour fonts (emoji), `font-feature-settings`, `font-variation-settings`
  (a variable font is set in its default instance, made bolder or leaned
  when the style asks), `writing-mode` (vertical text is set level), and
  `tref`.
- The joined forms of Indic and other complex scripts. Arabic is joined and
  Hebrew and Arabic run right to left.
- `clip-path` given as a CSS shape, filter inputs from the page behind
  (`BackgroundImage`) and `FillPaint`/`StrokePaint`, colour functions beyond
  `rgb()` and `hsl()`.
- WOFF2 fonts. (An embedded GIF is drawn as its first frame.)
- A font used in place of the one asked for, by both names.

## Text and fonts

Text becomes glyph outlines, painted like any path. Fonts are looked for
in this order: the file's own `@font-face` fonts held as `data:` URLs
(TrueType, OpenType, WOFF), the ones given (`--font`, or `addFont` in the
module), then the machine's, by family, weight, slant and width as CSS
matches them. A family that is not there is set in a stand-in (Liberation
Sans for Arial, and so on) and a character no font asked for has in any
font that has it. In the browser nothing is installed: with no font added,
text is not drawn and the report says which script it is in.

Set: kerning (GPOS or `kern`), ligatures and glyph substitution that needs
no context, marks on letters, per-character `x`, `y`, `dx`, `dy` and
`rotate`, `text-anchor`, letter and word spacing, `textLength`, baseline
shifts and alignments, decorations, small capitals, `textPath`.

## How it is drawn

`src/io/svg` turns the file into a display list in device pixels;
`src/draw` draws the list and knows nothing of SVG, so that another vector
format can use it.

- `document`: the tree, names and values borrowed from the text, with CSS
  cascaded (`css`; rules are found by the id, class or tag they end in).
- `scene`: styles inherited, references followed, coordinates mapped. Its
  neighbours `shapes`, `text`, `servers`, `filter`, `picture` do what their
  names say.
- `draw::compose`: a band of rows at a time (a quarter megapixel), so a
  canvas is never held whole. Coverage is by exact area (`draw::raster`),
  colours are premultiplied floats, and the rows leave as straight
  eight-bit RGBA.
- A filter's region is cut to what can reach the canvas, worked out on an
  upright grid at the drawing's scale (then turned or skewed into place). One
  too large to hold (80 MB, less inside another filter) is worked out some rows
  at a time with the rows around them that show in them, or, where that is not
  enough, at a lower resolution, which is reported. A filter that ends in a
  wide blur is always worked out at a lower one: nothing finer is left in it.
  The steps design tools write that change nothing are passed over.
- A pattern a few of whose tiles show is drawn as copies of its content; more
  are drawn once as pixels and repeated.

## Tracing a picture

Every raster format to SVG (`sublime convert logo.png logo.svg --colors 4`),
for logos, icons and line art. `src/trace` does it and knows no SVG;
`io::svg::write` writes the paths.

- **Colours** (`palette`). Pixels like their neighbours are gathered into
  clusters by Oklab distance, merged until the eye tells the rest apart, or
  to the number asked. A colour found only in lines too thin to have such a
  pixel is added when no mixture of the others explains it.
- **What is no colour** (`labels`). Where flat areas are uneven beside the
  edges, compression or enlarging has been at the picture. A colour of it
  that lies only in slivers between two others, near the line between those
  or just past its ends, or in specks little different from what is round
  them, is left out; an outline is far from both its sides, and a thin line
  has one colour on both. `--colors 8` then gives as many as there are, and
  a warning when that is fewer. Such a picture is fitted, and its specks left
  out, as loosely as its edges are wide.
- **Whose a pixel is** (`labels`). A pixel on an edge is a mixture of the
  colours on its two sides, not a colour of its own: it goes to the side
  that covers more of it, more being less where a line is too thin to cover
  any pixel whole.
- **What lies over what** (`order`). Every edge is drawn once, by the shape
  on top, and the shape below runs on under it, so no renderer shows a gap
  between them. A shape inside another lies on it. Where the background
  shows inside a shape, that has a hole.
- **Where an edge runs** (`edge`). Summed along a line across the edge, how
  far each pixel is covered says where the edge crosses, for a straight edge
  exactly: within 0.02 pixels of the truth on a circle.
- **Lines and curves** (`fit`). Corners are where two straight stretches
  meet; between them, long straight stretches are lines and the rest as few
  cubic curves as pass within a tenth of a pixel (more for pictures over 300
  pixels, for a JPEG's uneven edges, and by `--smoothing`).

A picture with hard edges (no half-covered pixels) is told by those edges
and fitted by the middles of its steps. A small one (65,536 pixels at most)
with a shade of its own at every other pixel is traced twice, as it is and as
pixel art: its pixels sorted into colours, then made four times larger with
each new pixel going to the colour that has most of what is round it. The
second drawing is taken when it is about as near to the picture, with a
warning that a larger picture traces better. Transparency is an area like any
other, not painted; areas that are see-through keep their opacity.

### Black and white, and paper in shadow

`--colors bw` parts black from white at one lightness, halfway between the
means of the two groups that part best, or at `--threshold <n>`. On a
photographed page that draws the shadows black, so there the light is divided
out first (`light`): `--threshold local` asks for it, and without a threshold
it is done when the picture is a page under uneven light.

- **The light** is the lightness of the paper, by cells, 256 along the longer
  side. Dark things up to 11 cells wide (4% of the picture) are filled from
  what is round them; a shadow, being wider, stays and keeps its edge.
- **A solid shape** is wider too. It is told from a shadow by its edge: a
  shadow leaves over 38% of the paper's value and ink does not, nor does a
  shadow have a colour of its own. Such a shape takes the light of the paper
  around it, from its edge inwards, and so stays solid. A wide grey area on
  paper is not to be told from a shadow, and becomes white.
- **Ink and paper**: with the light gone, the threshold lies halfway from the
  paper's value to the ink's, but at least five times the paper's own grain
  below it, so that texture makes no specks and pencil is found.
- **When it is done unasked.** All of these: 200 pixels or more on the longer
  side, nothing transparent, the darkest light 20% to 85% of the brightest,
  solid shapes over at most 60%, paper and ink together at least 88% and ink
  at most half, and a grain or noise all over the paper, which a drawing has
  not (nor has a photo that was smoothed: ask for `local` there).
  Otherwise the drawing is what it was before. None of the drawings and
  photos tried was taken for a page (`DOCS/benchmarks/trace.md`).

### Pixel art

`--shapes pixels` (`src/trace/pixels.rs`) draws the picture's own pixels
instead: squares of one colour that share a side are one outline, with nothing
but corners in it, a layer a colour, the commonest first. When nothing is
transparent that one is a rectangle of the whole picture, as in any tracing;
the others have holes where it shows. Drawn at its size the drawing is the
picture, pixel for pixel, see-through pixels too (their colours are kept as
they were read: multiplied by a small alpha they are not to be had back).
Squares that touch at a corner only are two shapes.

Every change of colour lies on a grid; its width is the greatest common
divisor of their places and of the sides, and a unit of the drawing is a
square of it. A picture cropped off its grid is drawn as exactly, by its
pixels. `shape-rendering="crispEdges"` keeps browsers from letting what is
behind show between two squares at other sizes; a program that does not heed it
may show hairlines.

Where there is no grid and there are more than 64 colours, one is looked for
as compression leaves it: at least three quarters of the steps in lightness on it,
by their height, and
the middle of each square even. The squares get the middle value of that
middle, and colours within 12 of a commoner one are that one. Taken only when
there were over 256 colours or it makes them four times fewer, so that a
palette is never touched, and reported.

It takes none of the other options: every one of them would lose a pixel or a
colour, so `--colors`, `--threshold`, `--smoothing`, `--corners` and
`--despeckle` are refused beside it. So is a drawing of more than a million
corners (a photo of half a megapixel; it would be over ten megabytes).

What traces badly:

- Gradients become bands of flat colour, and soft shadows bands of opacity.
- Pixel art and sprites, without `--shapes pixels`: round shapes in the right
  colours, but a guess; details of a pixel or two are lost.
- Thin coloured lines in a JPEG that keeps colours at half the resolution may
  come out in the colour of a darker line near them.
- Text under about 12 pixels tall: strokes a pixel wide come out uneven.
- Thin bars of a shade between two others in the picture (gray rules on a
  white page with black text) may be drawn thinner in the darker one.
- Round corners under two pixels in radius become sharp.
- Two see-through areas side by side meet edge to edge, so a faint seam may
  show between them.
- Photos. One is traced at a megapixel at most, specks under 12 pixels left
  out, and the warning says that tracing is not meant for it.

A picture of more than 16 megapixels is traced at a half or a third of its
size, its drawing the size of the picture. At most 20,000 areas are drawn:
larger specks are left out until there are no more, which is reported.

No other conversion goes through a tracing, PDF pages are not traced (their
vectors are not read), and SVG is not traced into itself. A name ending in
`.svgz` is written uncompressed all the same.

## Limits

Refused with an error, never a hang, a crash or part of a drawing. All are
counted, not timed, so a file is refused on every machine or on none
(`src/limits.rs`, `DRAW_*`):

- elements nested over 256 deep, or more than 250,000 of them; entities that
  expand past four times the file; canvases over 400 megapixels or 2^20 on a
  side;
- drawing: 1.6 billion pixels painted, and 64 more for each pixel of the
  canvas (3.2 billion at most when the canvas is the file's own size, not one
  asked for). A gradient, a picture, a blend mode, a stroke's outline and each
  filter effect count for what they cost beside a plain fill. Pattern tiles
  and SVG pictures inside the file draw on the same budget;
- building: elements drawn again (`use`, clips, masks, patterns), about 196,000 of
  them beyond going over the file itself, fewer when their paths are long;
- one outline: 1.5 million points, curves flattened and dashes cut;
- memory: 50 megapixels of embedded pictures; layers, running filters and kept
  filter results 224 MB, less what the list of what to draw holds; pattern tiles 4 megapixels and two for each of the canvas.

Reference cycles are cut where they close. A filter step nothing reads is not
worked out.

## Checked against

resvg's own test suite (1,850 files with reference images) and real files
(Wikimedia illustrations, icon themes, 2,097 logos) against resvg 0.49, and
Chrome where those two differ. `DOCS/benchmarks/svg-png.md` has the numbers,
the speed and the memory. Where browsers and resvg disagree the browsers
win: markers go on paths, lines and polygons only, `baseline-shift` moves a
whole `text`, and a filter that is not found is ignored.
