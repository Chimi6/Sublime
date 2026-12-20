# Image orientation

A camera stores its pixels as the sensor read them and says how to turn
them for display: Exif's Orientation tag (TIFF tag 274), or in HEIF the
`irot` (quarter turns anticlockwise) and `imir` (mirror) properties.
Sublime shows an image the way a browser's `<img>` does under CSS
`image-orientation: from-image`, the default in every engine: what a
reader turns, every conversion and resize (`--width`, `--height`, `--fit`,
`--scale`) sees already upright, and `probeImage` reports both shapes. A
resize is measured against the upright size, so a box of a browser
preview's shape fits without stretching.

## The rule

| Format | Turned by | Not turned by |
|---|---|---|
| JPEG | Exif (APP1) Orientation | |
| PNG | Orientation in an `eXIf` chunk before the first `IDAT` | `eXIf` after the image data (browsers read it only before); Exif in text chunks (`Raw profile type exif`, as ImageMagick writes it), which no browser reads |
| TIFF | the first page's Orientation tag | |
| HEIC/HEIF | `irot` and `imir`, in the order the item lists them, after `clap` | the Exif item's Orientation (a copy at most; the HEIF properties rule, as libheif and Apple read it) |
| WebP | | the `EXIF` chunk's Orientation: Chromium's and Firefox's WebP decoders do not read it, so a turned WebP would no longer match its preview |
| AVIF | not decoded (no AV1 decoder) | |

An Orientation outside 1 to 8 is read as none (upright), as browsers read
it.

The eight values, as `src/io/orient.rs` applies them (the displayed pixel
(x, y) of a `w` by `h` stored image):

| Value | Shown | Stored pixel at (x, y) |
|---|---|---|
| 1 | as stored | (x, y) |
| 2 | mirrored left to right | (w-1-x, y) |
| 3 | half a turn | (w-1-x, h-1-y) |
| 4 | mirrored top to bottom | (x, h-1-y) |
| 5 | transposed | (y, x) |
| 6 | a quarter turn clockwise | (y, h-1-x) |
| 7 | transverse | (w-1-y, h-1-x) |
| 8 | a quarter turn anticlockwise | (w-1-y, x) |

5 to 8 trade the width and the height.

## Metadata written

Exif carried into the output (JPEG and HEIC into PNG, JPEG and HEIC) says
Orientation 1, since the pixels are upright already: nothing applies the
turn twice. PNG, WebP and TIFF Exif is not carried. A JPEG whose Exif turns
it is not copied onto a PDF page as it is (a PDF viewer would show it as
stored): it is decoded, turned and drawn.

## Telling the stored size from the shown one

`probeImage(bytes, format)` in the browser (`converters::image::probe_image`
in the library) gives `width` and `height` as shown, `storedWidth` and
`storedHeight` as stored, and `orientation`: the Exif value the reader
applies (HEIF's `irot` and `imir` put in the same terms: a quarter turn
anticlockwise is 8, `imir` axis 0 is 4 and axis 1 is 2), or `null` when
the file says nothing Sublime applies. A reader tells a sink the turn
through `RowSink::turned` before `start`.

## Tests

`tests/fixtures/orientation/` (`scripts/gen-orientation-fixtures.py`,
standard library only): a 48 by 32 picture of six coloured blocks with
each orientation as PNG, WebP (lossless) and TIFF, and a PNG whose `eXIf`
follows its `IDAT`. `tests/orientation.rs` converts, resizes and
re-encodes them through the binary and checks every pixel or block against
Exif's definitions (the PNG and TIFF outputs match Pillow's
`ImageOps.exif_transpose` to the byte); `wasm/smoke.mjs` and
`wasm/threads.mjs` check `probeImage` and the conversions in the modules.
