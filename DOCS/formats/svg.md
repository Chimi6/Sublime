# SVG

Scalable Vector Graphics: shapes, text, and effects described in XML. A
raster image is asked of it, so Sublime draws it, with its own renderer:
`svg` (and gzip-compressed `svgz`) to every image format, PDF and HEIC
included. SVG is read, not written.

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
- An embedded GIF (there is no reader), and WOFF2 fonts.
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
- A filter needs its pixels whole. Its region is cut to what can reach the
  canvas, worked out on an upright grid at the drawing's scale (then turned
  or skewed into place), and over 8 megapixels at a lower resolution, which
  is reported.
- A pattern a few of whose tiles show is drawn as copies of its content; more
  are drawn once as pixels and repeated.

## Limits

Refused with an error, never a hang or a crash: elements nested over 256
deep, entities that expand past four times the file, canvases over 400
megapixels or 2^20 on a side, and drawings that ask for more work than any
real one (`use` that multiplies, layers on layers, dashes without number):
building and drawing each have a budget. Embedded pictures share a quarter of a gigapixel; layers a gigabyte. Reference cycles are cut where they close.

## Checked against

resvg's own test suite (1,850 files with reference images) and real files
(Wikimedia illustrations, icon themes, 2,097 logos) against resvg 0.49, and
Chrome where those two differ. `DOCS/benchmarks/svg-png.md` has the numbers,
the speed and the memory. Where browsers and resvg disagree the browsers
win: markers go on paths, lines and polygons only, `baseline-shift` moves a
whole `text`, and a filter that is not found is ignored.
