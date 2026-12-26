# Sublime in the browser

`sublime.wasm` is the whole converter as a WebAssembly module: every
format and path the command line has, running inside the visitor's
browser. Files never leave their machine. The module has no dependencies
and no JavaScript beyond the one small file that moves bytes in and out.

## Use it on a page

Put `sublime.wasm`, `sublime.js` and `sublime-media.js` (which `sublime.js`
imports) next to your page and:

```html
<script type="module">
  import { Sublime } from "./sublime.js";
  const sublime = await Sublime.load(new URL("./sublime.wasm", import.meta.url));
  const bytes = new Uint8Array(await file.arrayBuffer()); // from an <input type="file">
  const result = sublime.convert(bytes, "pages", "docx");
  if (result.status === "converted" || result.status === "converted-with-loss") {
    download(result.bytes, "document.docx"); // a Blob and an <a download>
  }
</script>
```

`index.html` in this folder is a complete page: pick a file, choose a
target from the paths the module reports, convert, download. Copy it or
read it.

The API (`sublime.js`):

- `Sublime.load(source)`: `source` is a URL, a `Response`, or the bytes.
- `sublime.convert(bytes, from, to, options)` returns
  `{ status, bytes, message, parts, warnings, losses, uncovered, crashed }`. `options` is optional and
  takes the command line's flags without their dashes, with the same
  meanings: `{ quality: 60, effort: "fast", sheet: "Data", page: 2,
  delimiter: ";" }`, and for images `{ width: 640, height: 480, fit:
  "cover" }`, `{ scale: 0.5 }`, or for an icon `{ sizes: [16, 32, 48] }`
  (`formats()` says which formats honour which). With a resize, an image
  also converts to its own format (`convert(png, "png", "png", { width:
  64 })`), and the resize is reported in `losses`.
  An option the conversion does not use comes back in `warnings`, along
  with anything the converters warned of in this file (a text box
  written after the text, a cell's validation rule left out); a value out of range fails the conversion.
  `status` is `converted`, `converted-with-loss`, `failed` (the message
  is the error), `no-path`, or `unknown-format`. It is
  `converted-with-loss` when this file lost something (`losses` is not
  empty) or the path loses something of every file (into JPEG, HEIC, a
  document into Markdown); a path that only may lose something and lost
  nothing of this file, an 8-bit PPM into PNG, is `converted`, as the
  command line exits 0. Either way the message says what the path may
  lose, for any file, and then, after `In this file:`, what this one did
  lose; `losses` is that second part as an array, empty when nothing was
  reported lost. `uncovered` is `null`, or for a PDF written without a
  font for some of its text, what was missing (see Fonts below).
  `error` is `null`, or for a stream copy refused because the target
  cannot hold one of the file's streams, which streams and what holds
  them (see Errors, under Video and audio files).
  `bytes` is a `Uint8Array` you own (see Copies below for
  `copy: false`). The input is a `Uint8Array`, any other typed array or
  `DataView`, or an `ArrayBuffer`. `parts` is how
  many files the result holds: a workbook's sheets (or a document's
  tables) into a one-table format such as CSV give one file per part,
  returned together as a ZIP (`parts` above 1), named as the command line
  names them (`Sales.csv`, `Costs.csv`).
  `crashed` is true when the conversion trapped (the engine's stack or
  memory ran out): that call is `failed`, the module is reloaded from its
  compiled code, and later calls work; when the browser only allows the
  reload asynchronously, `await sublime.ready()` before the next call.
  The readers refuse nesting past 256 levels and sizes past 2 GiB, so a
  trap should not happen; `wasm/hostile.mjs` runs the hostile-input
  corpus through the module to keep it so.
- `sublime.createMuxer(format, options)`: WebCodecs output into MP4,
  MOV, M4A, WebM or Matroska as it is encoded ("A muxer for WebCodecs");
  `sublime.remux` and `sublime.probe` for files too large to bring in.
- `sublime.createAudioEncoder("aac", options)`: AAC packets a piece at a
  time, for the muxer ("AAC packets for the muxer"); and
  `sublime.estimateIndexBytes(counts)`, the room a fast-start MP4's index
  takes.
- `sublime.probeImage(bytes, from)`: an image's size as displayed and as
  stored, and its Exif orientation, without converting it (see Image size
  and orientation below).
- `sublime.encodeRGBA(width, height, pixels, to, options)` and
  `sublime.encodeRGB(...)`: pixels you already hold (a canvas's
  `ImageData`) written as an image, with no file to parse; the result is
  `convert`'s (see Pixels from a canvas below).
- `sublime.encodeAudio(pcm, spec, to, options)`: samples you already
  hold (a decoded `AudioBuffer`) written as an audio file (MP3, M4A,
  AAC, FLAC, WAV, AIFF), with no WAV made first; the result is
  `convert`'s (see Samples from an AudioBuffer, and AAC and M4A, below).
- `sublime.formats()`: `[{ id, name, extensions, category, read_options,
  write_options }]`. The two arrays hold the options that mean something
  when the format is read or written, as data to build controls from
  (see Options below).
- `sublime.addFont(bytes, { face })`, `sublime.fonts()`,
  `sublime.clearFonts()`, `sublime.uncovered(text)`: fonts for written
  PDFs (see Fonts below).
- `sublime.paths()`: `[{ from, to, fidelity }]`.
- `sublime.formatFor(fileName)`: a format id from the extension, or null.
- `await sublime.remux(file, from, to, options)`, `await
  sublime.probe(file)` and `sublime.createMuxer(format, options)`: video
  and audio files too large to hold, copied between containers as a
  `Blob` of slices, described from their index, and written from
  WebCodecs chunks (see Video and audio files below). These live in
  `sublime-media.js`, which `load` imports for a module that has the
  containers (the full modules and the bundles with the media family):
  put it beside `sublime.js` with those. A bundle without media never
  asks for it.

Format ids are the ones `sublime formats` prints (`pages`, `docx`,
`markdown`, `html`, `text`, `csv`, `json`, ...).

## Options

Each entry of a format's `read_options` and `write_options`:

```json
{ "name": "quality", "flag": "--quality", "type": "integer",
  "min": 1, "max": 100, "default": 85,
  "description": "How much of the picture a lossy writer keeps: 1 (smallest) to 100 (best)." }
```

- `name`: the key `convert`'s `options` takes. `flag`: the same option
  on the command line. A name may be written as it is listed
  (`"no-audio"`, `"strip-metadata"`) or in camel case (`noAudio`,
  `stripMetadata`): the module reads both as one option, at every call
  that takes options (`convert`, `remux`, `encodeRGBA`, `encodeRGB`,
  `encodeAudio`, and `createMuxer` with its tracks, whose own options
  are listed in camel case: `expectedDuration` or
  `"expected-duration"`). `probe` takes none.
- `type`: `integer` (with `min`, and `max` when there is one), `number`
  (`scale`: with `min`, which the value must be above; `dpi`, 1 to 10,000), `choice` (with
  `values`, the strings allowed), or `text` (`sizes` is sizes between
  commas; an array of numbers is joined so).
- `default`: what is used when the option is absent, where that is one
  fixed value (`quality` differs by format, and WebP has none: it is
  lossless until a quality is given; `effort` is `balanced`).
  Absent otherwise: `sheet` and `page` then read the first or every
  part, and `delimiter` is detected when read and a comma when written.
- `description`: one line for a label or tooltip.

The options are `quality`, `effort`, `sheet`, `page`, `pages` and `dpi`
(PDF pages drawn, below), and `delimiter`,
the resize options every image writer takes: `width`, `height`,
`fit` (`contain`, `cover`, `fill`, `inside`), `scale`, and for ICO
`sizes` (see `DOCS/RESIZING.md`), and those of the media containers:
`no-audio`, `no-video`, `no-subtitles`, `audio-track`, `strip-metadata`, `rotate`,
`start`, `end`, `layout`, `drop-unsupported` and `subtitles` (see Video and
audio files below), ADTS's `adts-tags` and M4A's `codec` (see AAC and M4A), and
SVG's `shapes`, `colors`, `threshold`, `smoothing`, `corners` and `despeckle` (see
Tracing a picture into SVG), and
HTML's `images`, for a document's pictures: `embed` puts them in the page
as `data:` URIs, `names` makes each `src` the picture's path in the source
file, percent-encoded (`decodeURIComponent` gives the entry's name in the
EPUB, Word, OpenDocument or Pages package; RTF has no files in it, and its
pictures are numbered), and says in `losses` that they are not carried. When
absent, pictures are embedded, except from EPUB, where `src` is the file
name alone: a picture book as one string takes far more memory. Two more
types come with them: `boolean`, and `time` (seconds as a number, or
`[hours:]minutes:seconds` as text); and `files`, for `subtitles` alone: an
array of `{ file, bytes, language, name, default, forced }`.
For a conversion, offer the source format's `read_options` and the
target's `write_options`; one that the path chosen does not use comes
back in `warnings`.

`effort` trades time for size and never changes the content. For PNG
(and the PNG images inside an ICO, and image pages in a PDF) `fast` is a
different compressor from `balanced`, made for results shown or used at
once: on a 4000 by 3000 photograph it writes the PNG in about a third of
the time for 2% more bytes; on a screenshot and a graphic it is 3 and 9%
larger than `balanced` in half to two thirds of the time
(`DOCS/benchmarks/wasm.md` has the table, beside zlib's levels 1 and 6).
The pixels are the same.
`max` takes several times `balanced`'s time for a few percent fewer
bytes. For lossless WebP and HEIC `fast` and `max` are steps of their own
too; for TIFF and the ZIP-based documents `fast` writes what `balanced`
does. Two of the command line's flags are not here because
they mean nothing in the module: `--jobs` (the module has one thread)
and `--font` (it names a file; the module takes fonts through `addFont`,
and `font` as an option fails with a message saying so).

## Drawing SVG

`convert(svg, "svg", to, options)` draws an SVG (or an `.svgz`) into any
image format, at its own size or the one `width`, `height`, `fit` or
`scale` asks for: it is drawn at that size from the vectors, so
`{ width: 4000 }` is as sharp as the drawing. `DOCS/formats/svg.md` says
what is drawn.

Nothing the file links to is fetched, and scripts in it do not run. Text
needs a font: none is installed in a browser, so give the module the ones
you want with `addFont` (below), and text in a family you gave is set in
it, other text in the first font you gave that has its characters. Text no
font covers is left out, a loss, and `result.uncovered` says in which
scripts, as for a PDF, so a page can fetch a font and convert again. Fonts
the file itself embeds (`@font-face` with a `data:` URL; TrueType, OpenType
or WOFF) are used without asking.

## Tracing a picture into SVG: `openTracer`

`convert(png, "png", "svg", options)` traces any raster picture the module
reads into a drawing: flat areas of colour with lines and curves for
edges, a view box, and no bitmap in it. It is made for logos, icons and
line art; a photo comes out, in bounded time and size, with a warning that
it is not. For a page with sliders, open the picture once and trace it as
often as the options change:

```js
const tracer = await sublime.openTracer(bytes, "png"); // or an ImageData alone
slider.oninput = async () => {
  const drawn = await tracer.trace({ colors: 6, smoothing: Number(slider.value) });
  if (drawn.status !== "converted-with-loss") return;
  URL.revokeObjectURL(preview.src); // preview is an <img>: nothing in the SVG can run
  preview.src = URL.createObjectURL(new Blob([drawn.svg], { type: "image/svg+xml" }));
};
// ... when the page is done with it
tracer.close();
```

The same code runs on the three loaders. In a build with the svg family:
the full modules and `sublime-images-svg`; ship `sublime-trace.js` beside
the loader (`bundles.json` lists it in `files`, and says `tracing: true`).

| Option | Values | Default | |
|---|---|---|---|
| `shapes` | `"curves"`, `"pixels"` | `"curves"` | `pixels` is for pixel art (below): every pixel a square in its own colour. It takes none of the options that follow (refused otherwise). |
| `colors` | `"auto"`, 2 to 64, `"bw"` | `"auto"` | How many colours, transparency not counted; fewer, with a warning, when no more cover an area of their own. `auto`: as many as the picture is found to have, 24 at most by its flat areas. `bw`: black shapes on white. |
| `threshold` | `"auto"`, `"local"`, 0 to 255 | `"auto"` | With `bw` only (refused otherwise): what is darker is black. A number is for the whole picture; `local` is for each place by the paper around it, for photos and scans of paper with shadows; `auto` is `local` when the picture is a page under uneven light, and else one threshold found from the picture. |
| `smoothing` | 0 to 100 | 50 | How far a curve may pass from the picture's edge. 0 keeps every wobble; 100 gives the fewest curves. |
| `corners` | 0 to 100 | 50 | How readily a turn is a sharp corner. 0 rounds them all. |
| `despeckle` | 0 to 10,000 | 4 | Areas of fewer pixels take the colour around them. |

`formats()` lists them under `svg`'s `write_options` (`colors` and
`threshold` as an `integer` with `values` for the words they take besides).

- **`trace(options, { signal })`** resolves to `{ status, svg, bytes,
  message, width, height, colors, nodes, warnings, losses }`: `svg` the
  drawing as a string and `bytes` the same as UTF-8; `colors` the fills in
  it, `"#rrggbb"` (`"#rrggbbaa"` when see-through), the bottom first;
  `nodes` how many points its lines and curves join at. `status` is
  `"converted-with-loss"` (a tracing always is), `"failed"` with the reason
  in `message` for an option it does not take, or `"cancelled"`.
- **Pixel art** (`shapes: "pixels"`): nothing is smoothed and no colour lost.
  Equal pixels that share a side are one square-cornered outline, and the
  drawing has the picture's own pixels when it is drawn at its size. Art that
  was enlarged a whole number of times is found by its grid: `pixel_size` in
  the result is how many of the picture's pixels one square is wide (1 when it
  was not), and the drawing's units are squares (`viewBox="0 0 16 16"` for a
  sprite of 16 by 16, whatever `width` is). Such art saved as a JPEG or a
  lossy WebP is found too, each square in the colour of its middle and colours
  nearly alike as one, with a warning. A picture whose pixels make over a
  million corners, or of more than 16 megapixels, ends `"failed"`.
- **Stale runs end by themselves.** A call to `trace` cancels the run
  before it on the same tracer; so do `close()` and an aborted `signal`.
  The cancelled call resolves with `status: "cancelled"`: nothing is
  thrown. Work is done in steps of some milliseconds with the page's events
  let in between; a run ends at the next step.
- **What a run finds is kept for the next**: with only `smoothing` or
  `corners` changed, the colours and edges are not looked for again, and
  with only `despeckle` changed the colours are not. At 1000 by 1000
  pixels in the fast module a change takes 5 to 20 ms
  (`DOCS/benchmarks/trace.md`); a JPEG's colours, told from what its compression
  leaves, 50 to 150.
- **Memory**: a picture held takes about 15 bytes a pixel, 20 once it was
  traced with `bw`; at most 16 are held at once.
- `openTracer` rejects a picture it cannot read, and an SVG. After a crash
  the picture is gone with the module's memory: `trace` rejects, and the
  page opens it again.

With an opaque picture the first path is a rectangle of the background's
colour, which a page can leave out for a drawing without one: the shapes
have holes where it shows through. How it is done, and what traces badly:
`DOCS/formats/svg.md`, "Tracing a picture".

## PDF pages

`convert(pdf, "pdf", "png", options)` draws a page into any image format:
the first, or `{ page: 3 }`, or several with `{ pages: "1-3,7,9-" }` or
`{ pages: "all" }`, which come back as a ZIP of a file each. The size is
`dpi` (150 when nothing is asked), `width`, `height` and `fit`, or `scale`.

For a viewer, `openPdf` reads the file once and draws its pages as they
are asked for, to pixels, in all three loaders alike:

```js
const pdf = await sublime.openPdf(bytes);       // a Uint8Array or ArrayBuffer, copied
pdf.pageCount;                                  // 14
pdf.pageSize(1);                                // { width: 612, height: 792 }, in points

const stale = new AbortController();
const page = await pdf.render(1, { width: 900 * devicePixelRatio, signal: stale.signal });
context.putImageData(new ImageData(page.data, page.width, page.height), 0, 0);
page.losses;                                    // what was not drawn as the file has it, by name

await pdf.close();                              // lets the file go
```

`pageSize(page)` is the page as it is shown, cropped and turned; pages
count from 1. `render(page, options)` resolves to `{ page, width, height,
data, losses }`: `data` is a `Uint8ClampedArray` of opaque RGBA that is the
caller's own. Its size is one of

- `width` or `height` in pixels, the other following from the page's shape;
  with both, `fit` as for `convert` (`contain` when not said);
- `scale`, a factor on points, as PDF.js has it: `scale: 1` is 72 dots an
  inch, `scale: devicePixelRatio * 96 / 72` a page at its paper size;
- `dpi`; 150 when no size is asked.

An option it does not know is refused by name. The page is drawn from the
file at each size, so zooming is a new `render` and always sharp; the file,
its fonts, its colour spaces and its small pictures are not read again.

**Abandoning a drawing.** `signal` is an `AbortSignal`. A drawing runs in
steps of a quarter of a megapixel (some milliseconds each), and between two
of them the signal is looked at: an aborted one rejects with the signal's
reason (an `AbortError`) and its memory is free at once. So a viewer aborts
the last page's or the last zoom's drawing when the next is wanted:

```js
let last = null;
async function show(number, width) {
  last?.abort();
  last = new AbortController();
  try {
    return await pdf.render(number, { width, signal: last.signal });
  } catch (error) {
    if (error.name !== "AbortError") throw error;
    return null;                                // a newer one took its place
  }
}
```

The first step runs the page's content (reading fonts and decoding images)
and is the one that is not cut short: some milliseconds for most pages, up
to a second for one full of large scans. Under `sublime.js` the steps run
where the caller does, giving other events a turn every 12 ms: use it in a
worker for a page that must not stutter. Under `sublime-threads.js` they run
in its worker, and other calls run between them.

Several drawings, of one file or more, may be under way at once and take
turns; at most 64 files are open and 64 drawings under way. `close()` lets a
file go, its drawings finishing. After a crash (`Sublime was reloaded`) open
the file again.

Text in the file's own fonts is drawn in them, and text in the 14 standard
ones (and Arial, Times New Roman, Courier New) in outlines the module
carries. Another font that is not in the file is looked for by name among
those added with `addFont`, then drawn in the standard one most like it (a
loss, by name); characters those lack, Chinese or Arabic say, come from any
font added that has them, and are left out, a loss, when none has. Fonts may
be added after the file is opened.

`openPdf` rejects for what is not a PDF and for one that asks for a password
(the message says `password`); encrypted files that ask for none open. It is
in the full modules and the `sublime-pdf` bundle; ship `sublime-pdf.js`
beside the loader with those (`files` in `bundles.json` lists it).
`DOCS/formats/pdf.md` says what is drawn and how.

## Image size and orientation: `probeImage`

A photo's pixels are often stored on their side, with a note saying how
to turn them: Exif's Orientation (JPEG, PNG's `eXIf`, TIFF) or HEIF's
`irot` and `imir`. Browsers turn them (`image-orientation: from-image`,
the default), and so does every conversion and resize here, the same
way: a PNG tagged 6 converts and resizes upright, and `width`, `height`
and `fit` measure the upright image. `probeImage` says what a file is
without converting it, so a page can size a resize from what its preview
shows:

```js
const info = sublime.probeImage(bytes, "png");
// { format: "png", width: 3024, height: 4032,
//   storedWidth: 4032, storedHeight: 3024, orientation: 6, color: "rgb" }
const thumb = sublime.convert(bytes, "png", "jpeg", { width: 320, height: 427, fit: "cover" });
```

- **`width`, `height`**: the size as displayed, what `convert` writes and
  a browser's `<img>` (its `naturalWidth` and `naturalHeight`) shows.
- **`storedWidth`, `storedHeight`**: the pixels as the file stores them.
- **`orientation`**: how they are turned to be shown, as Exif numbers it:
  1 upright, 2 mirrored left to right, 3 half a turn, 4 mirrored top to
  bottom, 5 transposed, 6 a quarter turn clockwise, 7 transverse, 8 a
  quarter turn anticlockwise; 5 to 8 trade width and height. HEIF's
  `irot` and `imir` are given in these terms. `null` when the file says
  nothing that is applied, as with a WebP's `EXIF` orientation, which
  Chromium and Firefox do not apply either, and a PNG `eXIf` after the
  image data. The rule per format: `DOCS/formats/orientation.md`.
- **`color`**: `"gray"`, `"gray+alpha"`, `"rgb"` or `"rgba"`.
- **`from`** is any image format read in the module: `png`, `jpeg`,
  `webp`, `heic`, `tiff`, `bmp`, `qoi`, `tga`, `ico`, `pdf` (its page
  image), and the Netpbm formats. JPEG, PNG and TIFF are read no further
  than their headers; WebP and HEIC are decoded to learn their size.
- **Errors** throw an `Error` with the reason (a file that is not the
  format, or a format that is not an image). The threaded loader's
  `probeImage` is the same as a promise.
- Exif written into the output (from JPEG and HEIC) says orientation 1:
  the pixels are upright already, so nothing turns them twice.

## Pixels from a canvas

A page that already holds pixels (a canvas it drew on, a video frame, a
page a PDF library rendered) does not need to wrap them in a file first:

```js
const img = ctx.getImageData(0, 0, w, h);
const out = sublime.encodeRGBA(img.width, img.height, img.data, "png", { effort: "fast" });
// out.status, out.bytes, out.message, out.warnings: as convert returns them
```

- **The pixel format** is `ImageData`'s: RGBA, four bytes a pixel, eight
  bits a channel, alpha not premultiplied, rows from the top down with no
  padding between them, so `pixels` holds exactly `width * height * 4`
  bytes (`encodeRGB`: RGB, three bytes a pixel, `width * height * 3`).
  Any other length is `status: "failed"` with a message, not a guess.
- **What `pixels` may be.** A `Uint8ClampedArray` (what `ImageData.data`
  is), a `Uint8Array`, any other typed array or `DataView` over the same
  bytes, or an `ArrayBuffer`. A view is read from its own offset and
  length. Anything else throws a `TypeError`.
- **`to`** is any image format Sublime writes: `png`, `jpeg`, `webp`
  (lossless, or lossy with a `quality`), `heic`, `tiff`, `bmp`, `qoi`, `tga`, `ico`, `pdf`, `pam`,
  `ppm`, `pgm`, `pbm`. `options` are the target's `write_options`
  (`quality` for JPEG, HEIC and WebP, `effort` for PNG, WebP, HEIC and others,
  and the resize options `width`, `height`, `fit`, `scale`, and for ICO
  `sizes`, which resize the pixels on their way to the writer as they do
  a file's: `encodeRGBA(w, h, img.data, "jpeg", { width: 320 })` is a
  thumbnail, and the resize is reported in `losses`);
  one the writer ignores comes back in `warnings`.
- **Opaque pixels lose their alpha channel, not their content.** When
  every alpha is 255 (a canvas with nothing transparent on it), the image
  is written as RGB: the same picture in three quarters of the samples,
  which is most of why a PNG from `encodeRGBA` takes half to two thirds
  of the time of the same pixels sent as an RGBA file. With any
  transparency the alpha is kept where the format has it (PNG, WebP,
  TIFF, ...) and flattened onto white where it does not (JPEG, PPM).
- **The status** is `convert`'s: `converted` for a lossless format,
  `converted-with-loss` for JPEG and HEIC, with the same message a file
  converted into them carries.

### Copies

How many times the bytes are copied, for a 48 MB image (4000 by 3000
RGBA), with what each costs in node on one core:

- **In, once.** `convert` and `encodeRGBA` write the bytes you pass into
  the module's memory in one `set` (about 3 ms for 48 MB), from whatever
  view or buffer you gave; nothing is copied in JavaScript first, and the
  array you passed is not kept. That copy cannot be avoided for
  `ImageData`, which the browser allocates itself.
- **Inside, none of the image.** `encodeRGBA` hands each row to the
  image writer from where your bytes lie. `convert` reads its input in
  place too: the module gives the readers a file in memory, so a reader
  that wants the whole file (WebP, HEIC, the two-pass readers) borrows it
  where, through 1.1.4, it first took a copy of its own.
- **Out, once, or not at all.** The module keeps its result in its own
  memory until the next call. `result.bytes` is by default a copy you
  own (48 MB: about 6 ms; a 3 MB JPEG: nothing measurable), which is the
  one to post to another thread: transfer `result.bytes.buffer`. With
  `{ copy: false }` among the options, `result.bytes` is instead a view
  of the module's memory:

  ```js
  const out = sublime.encodeRGBA(w, h, img.data, "png", { copy: false });
  const blob = new Blob([out.bytes]); // use it before the next call
  ```

  The view is valid until the next call on this instance (any call:
  the next conversion frees what it shows, and one that grows the
  module's memory detaches it). Use it at once: make a `Blob` of it,
  write it, upload it. Do not `postMessage` it: a WebAssembly memory
  cannot be transferred, and cloning a view of it clones the module's
  whole memory; for another thread the default copy is the one to send.

A page that used to build a PAM file around `ImageData` to hand to
`convert` was paying for that itself: allocating and filling 48 MB takes
14 to 17 ms in JavaScript, and flattening to RGB in a JavaScript loop
(for JPEG) about 30 ms. Inside the module the PAM header and its row
copies cost under 5 ms; the rest of the difference to `encodeRGBA` is
the alpha channel.

## Animations a frame at a time

GIF, animated PNG and animated WebP convert into each other like any files
(`convert(bytes, "gif", "apng")`; `png` is a still image, `apng` an
animation). For a page that edits them, `openAnimation` gives an
animation's frames one at a time and `createAnimationEncoder` takes frames
one at a time, in a module with the animation family (the full modules and
`sublime-images-animation`; the other image bundles read an animation's first
frame and report the others as a loss). No more than one canvas
is held on the way in and two on the way out, however long the animation is.

```js
const animation = sublime.openAnimation(bytes, { maxPixels: 40_000_000 });   // Uint8Array or ArrayBuffer; the format is told by its content
// { format, width, height, plays, frameCount, delays, duration, broken, warnings }
const { width, height, plays } = animation;
const encoder = sublime.createAnimationEncoder("gif", { width, height, plays, quality: 90 });
for (const frame of animation) {
  // frame.data: Uint8ClampedArray, RGBA, the whole canvas as a player shows it
  context.putImageData(new ImageData(frame.data, width), 0, 0);
  context.fillText("hello", 10, 20);
  encoder.addFrame(context.getImageData(0, 0, width, height), { delay: frame.delay });
}
const { bytes: gif, losses } = encoder.finish();
```

On the threaded loader every call returns a promise: `await
sublime.openAnimation(bytes)`, `for await (const frame of animation)`,
`await encoder.addFrame(...)`. Calls are taken in order whether or not each
is awaited. `for await` works on the plain loader too. The small and the
fast module share `sublime.js`, so all three modules have the same calls. The
loaders import `sublime-animation.js` for them: ship it beside the loader.

**An animation** has `format` ("gif", "apng", "webp", or "png" for a PNG
without frames, which is an animation of one), `width` and `height`, `plays`
(how often it plays in all, 0 without end), `frameCount`, `delays` (every
frame's, in milliseconds) and `duration` (their sum). All of it is known when
`openAnimation` returns, before any frame is decoded: the file's blocks are
stepped over once, nothing decompressed, which takes about as long as copying
the file. (Only a PNG that is cut short has its frames decoded, to tell which
are whole.)

**Broken files give what they have.** A file cut short or damaged is not an
error: `nextFrame()` gives every whole frame before the break and then `null`,
and `broken` says why: `{ code, message, frame }`, `code` "truncated" or
"damaged", `frame` the first that is not to be had. It is null for a sound
file. A cut is known at once, and `frameCount` counts the whole frames;
damage inside a frame's image data is found when it is reached. `warnings`
(`[{ code, message }]`) is what was wrong and read past: "no-trailer" (a GIF
without its end mark, perhaps cut after a frame), "trailing-data" and
"short-image". Only a file with no whole frame, no animation, or too large a
canvas makes `openAnimation` throw, an `AnimationError` whose `code` is
"truncated", "damaged", "not-animation" or "too-large".

**`maxPixels`** is the most pixels (width times height) a canvas may have. It
is compared with the size in the file's header, before room is made for any
pixels; the file's own bytes are in the module by then. Without it the limit
is 134,217,728.

- `nextFrame()`: the next frame, or `null` after the last: `{ index, width,
  height, data, delay, shownDelay, delayFraction, changed }`. `data` belongs
  to the caller: each frame has an array of its own, which no later call
  touches, so several can be held, changed or transferred. `changed` is the rectangle `{ x, y, width,
  height }` outside which the frame is the one before it: what a page has to
  draw again.
- `rewind()`: starts again from the first frame. A frame is drawn over the
  ones before it, so there is no stepping back but through the start.
- `close()`: lets go of the file, whose bytes the module holds. A loop over
  the frames closes the animation when it ends or is left.

**Timing** is what the file says: `delay` in milliseconds, and
`delayFraction`, `[numerator, denominator]` in seconds, exact. Browsers show a
frame whose delay is 10 ms or less for 100 ms; `shownDelay` is the delay with
that rule applied. Play frames by `shownDelay`, write them with `delay` (or
hand the frame over as it is, which keeps the fraction).

**An encoder** is made by `createAnimationEncoder(format, options)`, `format`
"gif", "apng" or "webp" (lossless, or lossy with a `quality`):

| Option | Meaning |
|---|---|
| `width`, `height` | the canvas: every frame is this size |
| `plays` | how often it plays; 0, the default, is without end |
| `effort` | `"fast"`, `"balanced"` or `"max"`, as for `convert` |
| `quality` | WebP: 1 to 100 codes the frames lossy, each lossless instead where that is smaller; exact without it |
| `quality`, `dither` | GIF, for frames of more than 256 colours: 1 to 100 (default 90), and `"diffusion"`, `"ordered"` or `"none"` |
| `colors` | GIF: the most colours of a palette, 2 to 256, transparency not counted |
| `lossy` | GIF: 0 (none, the default) to 200: how much colours may change for a smaller file. 40 halves a film clip |
| `palette` | GIF and APNG: the palette of every frame, kept in its order: RGBA bytes or a list of `[r, g, b, a]`, 256 at most. An APNG keeps every pixel exact, translucent ones too, and refuses a frame with another colour; a GIF's frames are set in it. With a fully transparent colour in it, frames can leave out what did not change |
| `mergeRepeats` | `true` leaves out a frame the same as the one before it, which is shown for the time of both |
| `alpha` | APNG: `false` when no frame has transparency, for a smaller file |
| `frameCount` | APNG: how many frames there will be, when it is known; then nothing is written over at the end |
| `onData(bytes, position)` | gives the file as it is made instead of keeping it; a promise it returns is waited for on the threaded loader. The last call may be for a position already written (the count of frames, the size) |

- `observe(pixels)`: before the first `addFrame`, for a GIF of one palette. Show
  it every frame (or some), then add them all: the palette is chosen for
  everything shown and no frame has another, so nothing flickers. Without it
  a frame that needs a palette of its own gets one: larger for few changes,
  closer in colour. Takes what `addFrame` takes.
- `addFrame(pixels, { delay })`: the whole canvas as RGBA, not
  premultiplied: a typed array, an `ImageData`, or a frame of `nextFrame`,
  which brings its delay. `delayFraction` gives the delay as a fraction
  instead. The rectangle that changed, how the frame is disposed of and its
  palette are worked out here; `changed` may say what to compare, when the
  page knows. The array can be used again when the call returns.
- `size`: the bytes made so far. A frame is written when the next one is
  given, which decides what becomes of it, so `size` and `onData` run one
  frame behind and every `addFrame` but the first adds to them. A search for
  a file under some size can `close()` as soon as `size` is past it.
- `finish()`: `{ bytes, losses }`, the file (null with `onData`) and what the
  format could not hold of the frames, in words.
- `close()`: drops an encoder that is not to be finished.

What is dropped, blended and rounded, and the odd files that are read, are in
`DOCS/formats/gif.md`.

## MP3 and samples from an AudioBuffer

A browser decodes audio (`decodeAudioData`) and has no MP3 encoder; the
module has one, in all three builds, with the same bytes from each.

```js
// A file the page was given:
const mp3 = sublime.convert(wavBytes, "wav", "mp3", { quality: 80 });
// Samples the page already decoded, with no WAV made first:
const buffer = await audioContext.decodeAudioData(arrayBuffer);
const out = sublime.encodeAudio(buffer, null, "mp3", { quality: 80 });
new Blob([out.bytes], { type: "audio/mpeg" });
```

- **Options.** `quality` is 1 to 100 as everywhere in Sublime (100 is
  best), and sets a variable bitrate: the level LAME calls `-V n` is
  `(100 - quality) / 10`, so 100 is `-V0` (about 240 kbps on the music measured), 80
  (the default) is `-V2` (about 175), 50 is `-V5` (about 115), 10 is
  `-V9`. `bitrate` asks for a constant rate instead, in kilobits a
  second: 32 to 320 at 32, 44.1 and 48 kHz, 8 to 160 at the lower rates;
  one the format does not have is `failed` with the list. `effort` is
  `fast`, `balanced` or `max`: how hard the encoder looks for the fewest
  bits at the same noise. The status is `converted-with-loss`: MP3 always
  loses something, and the message says what.
  The whole scale:

  | `--quality` | LAME's level | About, on music (kbps) | Cutoff (kHz) |
  |---|---|---|---|
  | 100 | `-V0` | 240 | 19.5 |
  | 90 | `-V1` | 205 | 19.0 |
  | 80 (the default) | `-V2` | 175 | 18.5 |
  | 70 | `-V3` | 155 | 18.0 |
  | 60 | `-V4` | 135 | 17.5 |
  | 50 | `-V5` | 115 | 16.5 |
  | 40 | `-V6` | 95 | 15.5 |
  | 30 | `-V7` | 75 | 14.5 |
  | 20 | `-V8` | 60 | 12.5 |
  | 10 | `-V9` | 40 | 10.5 |

- **`pcm` and `spec`.** An `AudioBuffer` (`spec` may be `null`: its own
  rate and channels are used); an array of `Float32Array`s, one a
  channel, with `{ sampleRate }`; one `Float32Array` of interleaved
  frames with `{ sampleRate, channels }` (`planar: true` if it holds a
  channel after another); or one `Int16Array` of interleaved frames.
  Floats have full scale at 1.0. `Sublime.samplesOf(pcm, spec)` gives
  the form the module takes, for a page that sends samples to a worker.
- **What MP3 holds.** One or two channels at 8, 11.025, 12, 16, 22.05,
  24, 32, 44.1 or 48 kHz. Nothing is resampled or mixed down yet: an
  `AudioContext` at 96 kHz, or 5.1, is `failed` with a message that says
  so. Make the context (or an `OfflineAudioContext`) at 44.1 or 48 kHz.
- **Length.** The file starts with a description frame (LAME's) that
  says how many samples the encoder added before and after the audio,
  so a browser, ffmpeg or our own reader plays exactly the samples that
  went in: `mp3 -> wav` gives a WAV as long as the one encoded.
- **Other targets.** `encodeAudio(pcm, spec, "m4a")` and `"aac"` (see
  AAC and M4A below), `"flac"`, `"wav"` and `"aiff"` work the same way;
  an image format is `no-path`.
- **Progress: `onProgress`.** A long encoding says how far it has come:
  `onProgress(fraction)`, from 0 to 1, rising, once each whole percent
  at most (a hundred calls however long the sound), the last with 1.
  It is how much of the samples the encoder has taken; `convert` takes
  it too, where it is how much of the input has been read.

  ```js
  const out = await sublime.encodeAudio(buffer, null, "m4a", {
    onProgress: (fraction) => { bar.value = fraction; },
  });
  ```

  The same in every loader. The plain one calls it during the call,
  which holds the thread it runs on: a page sees it from a worker that
  runs the module and posts the fraction on, or on the threaded loader,
  where the encoding runs on a worker and each fraction comes to the
  page as a message (between them the page's thread is free). A callback
  that throws does not stop the encoding: the plain loader throws its
  error when the call returns, the threaded one leaves it be. Not an
  option of the format: it is not in `write_options`, and the module
  never sees it.
- **Speed.** Under node on a desktop, a song of 4 min 41 s at the default
  quality: 3.8 s in the fast module (about 75 times real time), 5.2 s in
  the small one, 1.1 s in the threaded module with eight threads, which
  analyses frames on every worker and writes the same bytes. Decoding it
  back takes 0.5 s (1.3 s in the small module). `DOCS/benchmarks/wav-mp3.md`.

## AAC and M4A

Where a browser has no AAC encoder in WebCodecs (Firefox; Chrome on
Linux), the module has one, in all three builds, with the same bytes
from each: AAC-LC (`src/io/aacenc`), written as an M4A file or as a
raw ADTS stream (`.aac`).

```js
const buffer = await audioContext.decodeAudioData(arrayBuffer);
const out = sublime.encodeAudio(buffer, null, "m4a", { quality: 80 });
new Blob([out.bytes], { type: "audio/mp4" });
// A constant rate instead, and the stream without a container:
const adts = sublime.encodeAudio(buffer, null, "aac", { bitrate: 128 });
new Blob([adts.bytes], { type: "audio/aac" });
// A file the page was given:
const m4a = sublime.convert(wavBytes, "wav", "m4a", { bitrate: 192 });
```

- **Options**, MP3's names: `quality` is 1 to 100 (100 is best) and sets
  a variable bitrate; `bitrate` asks for a constant one in kilobits a
  second (any whole number from 8 a channel up to what the format's
  buffer holds: 264 kbps a channel at 44.1 kHz), kept on average through
  the bit reservoir, and padded where the sound needs less, so the file
  is as large as the rate says; with both, the bitrate wins and a
  warning says so. `effort` is `fast` (about twice as fast, a little
  worse), `balanced` or `max`. The status is `converted-with-loss`. On
  the music of `DOCS/benchmarks/wav-aac.md` (stereo, 44.1 and 48 kHz):

  | `quality` | About, on music (kbps) | Cutoff (kHz) |
  |---|---|---|
  | 100 | 255 | 20 |
  | 90 | 195 | 19.5 |
  | 80 (the default) | 160 | 19 |
  | 70 | 130 | 17 |
  | 50 | 100 | 15 |
  | 30 | 60 | 12 |
  | 10 | 30 | 8 |

- **What AAC holds here.** 1, 2, 3, 5 or 6 (5.1, its fourth channel the
  low-frequency one, as a WAV's is) channels, at 8, 11.025, 12, 16,
  22.05, 24, 32, 44.1, 48, 64, 88.2 or 96 kHz. Nothing is resampled or
  mixed: another rate or count is `failed` with a message that says so.
- **Length.** An AAC decoder gives 1024 samples of silence before the
  sound (the transform's overlap). An M4A file's edit list says to cut
  them, and the padding after the last sample: a browser, ffmpeg (which
  cuts the first and keeps the second) and our own reader play exactly
  what went in, and `m4a -> wav` gives a WAV as long as the one encoded.
  An ADTS stream has no way to say so: its decoders give the silence.
- **Tags in ADTS.** An ADTS stream (`.aac`) starts with a frame and
  carries no tags: those of the source (even only an encoder's name,
  which ffmpeg writes into every file) are dropped and said as a loss.
  Firefox refuses an ADTS stream that starts with an ID3 tag, in
  `decodeAudioData` and `<audio>` alike. `adtsTags: true` (`"adts-tags"`)
  writes them in an ID3 tag ahead of the frames anyway, for players
  that read one; `stripMetadata` wins over it.
- **The M4A file** has its index first (it plays while it arrives),
  keeps the tags and cover art of a converted file (`stripMetadata`
  leaves them out), and is written with `layout: "end"` or
  `"fragmented"` when asked.
- **The codec of an M4A file: `codec`.** Into `m4a`, `codec` says what
  the sound is written as, so that a call does the same whichever
  module runs it:

  | `codec` | What is written |
  |---|---|
  | `"aac"` | AAC: the sound encoded (an ADTS stream's frames copied, as they are AAC already) |
  | `"flac"` | FLAC in M4A, lossless: a FLAC file's frames copied as they are, other sound decoded and encoded as FLAC |
  | `"copy"` | the source's stream as it is, never encoded: a FLAC file's frames, an ADTS stream's AAC, an MP3's frames (few players take MP3 in an M4A file); refused for samples (WAV, AIFF) |
  | `"auto"` (or absent) | the module's default, below |

  The defaults, and what each module can do:

  | Module | `convert` into `m4a`, `codec` absent | `remux` into `m4a`, `codec` absent | `codec: "aac"` | `codec: "flac"` |
  |---|---|---|---|---|
  | full modules (`sublime*.wasm`) and `sublime-audio` | AAC encoded (WAV, AIFF, FLAC, MP3), an ADTS stream's AAC copied | the frames of a FLAC, MP3 or ADTS file copied | `convert` encodes; `remux` is `no-path` (it never encodes), but for an ADTS stream, copied | FLAC: copied from a FLAC file (`convert` and `remux`), encoded from WAV, AIFF, MP3 or ADTS (`convert`) |
  | `sublime-media` (no audio family) | the FLAC frames of a FLAC file copied | the same | `no-path`: this module converts nothing into AAC (the message says so; `createAudioEncoder` is what encodes there) | the FLAC frames of a FLAC file copied |

  A FLAC cut (`start`, `end`) on the media module keeps whole frames, while the audio module cuts exactly to the sample.

  `codec` is honoured from the audio files (WAV, AIFF, FLAC, MP3, ADTS);
  a container's tracks (MP4, Matroska, Ogg into M4A) are copied as they
  are and `codec` comes back in `warnings` as having no effect.
- **Speed and quality** against ffmpeg's encoder and libfdk_aac:
  `DOCS/benchmarks/wav-aac.md`. The threaded module encodes on one
  thread.

## Decoding audio without holding it: `decodeAudio` and `probeAudio`

`decodeAudioData` takes a whole file and hands back all of it as floats
at the context's rate: 1.4 GB for an hour of stereo, resampled, and
neither AIFF nor ALAC, nor in some browsers FLAC or Opus in MP4.
`decodeAudio` reads the file a
megabyte or so at a time and hands the samples over a chunk at a time,
at the file's own rate:

```js
// `file` is a File from an input or a drop (any Blob), or { size, read(offset, length) }.
const info = await sublime.probeAudio(file);
// { container: "flac", codec: "flac", sampleRate: 96000, channels: 2, bitDepth: 24,
//   frames: 345600000, duration: 3600, estimated: false, decodable: true, warnings: [] }

const decoding = sublime.decodeAudio(file, { start: 30, end: 90 });
// What probeAudio says, as soon as the file's start is read: it settles
// whether or not the loop below has begun.
const { sampleRate, channels: count, decodable, codec } = await decoding.info;
if (!decodable) {
  // Described, but no decoder here for `codec` (AC-3, protected WMA, ...):
  // the loop below would reject with codec-unsupported. Check first.
}
for await (const { channels, frameOffset } of decoding) {
  // channels: a Float32Array a channel, full scale at 1.0; frameOffset: the
  // frame of the audio its first sample is (here from 30 * sampleRate on).
}

// Or with a callback; resolves to the description, `read`, `held` and
// `warnings` (all of them, those found while decoding too).
const summary = await sublime.decodeAudio(file, { chunkFrames: 8192, onChunk: (chunk) => draw(chunk) });
```

- **What is decoded.** WAV (RIFF, RF64, the extensible format) and AIFF
  and AIFF-C with 8, 16, 24 and 32-bit integers and 32 and 64-bit
  floats; FLAC; MP3 (MPEG-1, 2 and 2.5 Layer III); AAC in ADTS frames
  (a `.aac` file); Windows Media Audio 1 and 2 (`.wma`, `.asf`, and the
  sound of `.wmv`); and the first audio track of a container:

  | Codec | MP4, MOV, M4A, 3GP | Matroska, WebM | Ogg (`.ogg`, `.opus`) | MPEG-TS |
  |---|---|---|---|---|
  | AAC (LC, HE-AAC v1 and v2) | yes | yes | | yes |
  | ALAC | yes | yes | | |
  | Vorbis | | yes | yes | |
  | Opus | yes | yes | yes | |
  | FLAC | yes | yes | yes | |
  | MP3 | yes | yes | | yes |
  | uncompressed | yes | yes | | |

  Anything else is described (`probeAudio`, `decodable: false`) and
  refused by name; check `decodable` (in `probeAudio`'s answer, or
  `await decoding.info`) before counting on the samples, since a file
  whose header reads is described before its codec
  is found to have no decoder here, and its decoding then rejects: `AudioDecodeError` with `code: "codec-unsupported"`
  and `codec` (`ac3`, `eac3`, ...). That includes files of a codec of
  their own there is no decoder for: MPEG audio Layer II and I (`.mp2`,
  `.mp1`; `codec` `mp2`, `mp1`, also in MPEG-TS), and what else an ASF
  file (`container` `asf`) may hold: Windows Media Audio 9 Professional,
  Lossless and Voice (`codec` `wma`, the message naming which; `wma` with
  `decodable: true` is version 1 or 2), another codec (`asf`), and a file
  protected by DRM (`wma-drm`), which can be decoded nowhere but in the
  player that holds its licence. `not-audio` is for a file
  that holds no audio at all, or none of a format told apart here.
- **Warnings.** `warnings` (in `probeAudio`'s answer and the summary)
  is an array of `{ code, message }`: `code` a short name to match on,
  `message` the words. Each is said once. The codes:

  | `code` | What was not decoded as it was made |
  |---|---|
  | `he-aac-core-only` | HE-AAC whose spectral band replication is not decoded: band replication that keeps the core's rate (downsampled), or that first appears after the stream's first frame; the AAC-LC core is given alone, with nothing above a quarter of the stated rate. HE-AAC whose first frame has band replication (nearly all of it) is decoded whole, at twice the core's rate, with no warning |
  | `he-aac-ps-left-out` | HE-AAC v2's parametric stereo that the setup rules out or the first frame did not have: the audio is mono |
  | `aac-channel-left-out` | an AAC channel the stream's setup does not list |
  | `aac-coupling-left-out` | an AAC coupling channel (it adds to others) |
  | `aac-damaged-silence` | damaged AAC packets, made silence (the message counts them) |
  | `wma-damaged-silence` | damaged WMA frames, made silence (the message counts them) |
  | `packets-dropped` | Vorbis or Opus packets, or an ASF file's, whose framing is damaged, dropped |
  | `asf-cut-short` | an ASF file with fewer data packets than its header counts |
  | `opus-concealed` | Opus frames the reference decoder would conceal, silence or started cold here |
  | `ogg-links-dropped` | a later link of a chained Ogg file coded otherwise than the first (another codec, rate or channels): it and the links after it |
  | `decoder-note` | anything else a decoder says (read `message`) |

  `notes`, in the summary only, has the same shape and says how the
  work was done when nothing is known to be wrong:
  `ogg-start-by-position`, a span of an Ogg file was jumped to, and
  `asf-start-by-time`, one of an ASF file (`.wma`). If the
  file is damaged and a page is missing in the part not read (rare),
  the span lies later than in a whole decode.

  `he-aac-core-only` is in `probeAudio`'s answer when the setup states
  band replication at the core's rate; in the summary when it first
  comes later in the frames. The others are found while decoding, so
  only the summary has them.
- **The samples.** Planar `Float32Array`s at the file's own rate,
  never resampled, mixed or clipped: an integer sample over its full
  scale (a 16-bit sample divided by 32768), a float as stored. The
  samples of a WAV, AIFF, FLAC or ALAC are bit for bit what `convert`
  writes as a WAV, at that scale, and so are Vorbis's and Opus's (32-bit
  floats in both, Opus at 48 kHz); an MP3's and an AAC's are the
  decoder's own before the rounding to 16 bits `convert` does (rounded,
  they are its WAV). Vorbis and Opus channels of more than two are put
  in WAV's order, as `convert` puts them.
- **A span.** `start` and `end` are seconds of the audio; the first
  chunk starts at frame `Math.round(start * sampleRate)` and the last
  ends before `Math.round(end * sampleRate)`, exactly: the frames are
  those of decoding the whole file. An MP3's encoder delay and padding
  (LAME's and Xing's description frame) are cut as `convert` cuts them,
  so frame 0 is the first sample that went into the encoder; so are an
  MP4's edit list (AAC's priming), Opus's pre-skip and a Matroska file's
  codec delay at the start, and at the end the edit list's length, an
  Ogg file's last position and Matroska's discard padding. How the
  start is reached: arithmetic for WAV and AIFF; FLAC's seek table and
  then a bisection on frame headers, each checked against its CRC;
  a constant-rate MP3 by arithmetic (frame k lies k frames' bytes in,
  with the padding the standard's rule puts before it), when the file
  bears the rule out, and any other MP3 by its frame headers counted
  from the start (no decoding; a Xing or VBRI table of contents says
  where a point lies, not which frame starts there), with sixteen
  frames decoded before the start so the bit reservoir and the filters
  are full; ADTS frame headers counted the same way; an MP4's sample
  tables, and in a fragmented MP4 the fragment found by its random
  access index (`mfra`) or by bisecting the file on the fragments'
  decode times, only the fragments from there on read. Matroska and
  WebM jump to the cluster before the start that the Cues name (read
  alone, where the seek head says they lie) or, without cues, that the
  cluster headers say (read one after another, each passed by its
  size); MPEG-TS bisects the file on its audio's PES times, and Ogg on
  its pages' positions, which place the packets there exactly (Vorbis
  too). In Matroska, WebM and MPEG-TS, where the
  packets after such a jump lie is read from their times, which the
  codec's step (MP3's 1,152 or 576 frames, AAC's 1,024, Opus's 120)
  makes exact, or from a FLAC frame's own number; a jump the packets
  there do not bear out (their times disagree with their lengths) is
  undone, in Ogg too (whose jumps carry a warning in `warnings`, as a
  page lost in the part not read cannot be seen), as is any for PCM and Vorbis in Matroska and
  WebM. What is read from the start passes the packets before the span
  without decoding them (Vorbis is the exception: a packet's length
  depends on the one before, so there a Vorbis span is decoded from the
  start and cut). Before the start an AAC decoder is run through
  two packets and an Opus decoder through 64, after which their output
  is that of decoding from the start, bit for bit, but for AAC's
  perceptual noise substitution: its noise generator runs through the
  whole stream, so the noise of a span's noise-filled bands is another
  draw of the same spectrum (a few hundredths of the signal).
- **Chunks.** `chunkFrames` frames each (65,536 when not given), the
  last shorter. The chunk's buffer is the caller's: keep it, transfer it,
  or let it go. A chunk's channels are views of one `ArrayBuffer`,
  `chunk.buffer` (in every loader): to post a chunk to a worker, put
  that buffer in the transfer list once. Listing each channel's
  `.buffer` names the same buffer twice, and `postMessage` throws
  `DataCloneError` ("duplicate transferable"):

  ```js
  for await (const chunk of sublime.decodeAudio(file)) {
    // Not [chunk.channels[0].buffer, chunk.channels[1].buffer]: one buffer.
    worker.postMessage({ channels: chunk.channels, frameOffset: chunk.frameOffset }, [chunk.buffer]);
  }
  ```

  The channels arrive as views of the one buffer moved, as they were.
- **Memory.** The module holds a slice of the file (1 MiB, two at most
  across a step) and a chunk, whatever the file's length; an MP4's
  sample tables beside them. `summary.read` and `summary.held` are the
  bytes of the file read and the most held at once.
- **Reading a `Blob`.** A read of a `Blob` costs a turn of the event
  loop or more whatever its length (in Chrome a round trip to the
  browser's process, milliseconds on a busy machine), so once two of
  the module's reads follow one another the loader reads 4 MiB at a
  time and serves the module's megabytes from that, reading the next
  4 MiB while the module decodes; in a worker it reads with
  `FileReaderSync`, which takes no turn of the event loop at all.
  An hour's WAV is read in 160 reads, not 607. Each block is read with
  `arrayBuffer()` into a buffer of its own, not with a BYOB reader into
  one buffer used again as before: in Chrome 158 a BYOB read of a
  `Blob` was seen to never settle, at random, hundreds of reads into a
  file, which stopped the decoding for good.
  `{ size, read }` is called as the module asks, a megabyte at a time.
  Decode in a worker when you can: the steps are the module's and run
  on the thread that called.
- **`probeAudio`.** Reads the file's start only, and its end where the
  length is told there (an Ogg file's last page, an MPEG-TS file's last
  PES packet of the audio, a fragmented MP4's last fragment, an ASF
  file's last packets when its header does not say), and answers:

  | Field | What it is |
  |---|---|
  | `container` | the file's format: `wav`, `aiff`, `flac`, `mp3`, `aac` (ADTS), `mp4`, `mov`, `matroska` (WebM too), `ogg`, `mpegts`, `asf` (`.wma`, `.asf`, `.wmv`), and for the refused ones `mp2`, `mp1` |
  | `codec` | `pcm`, `flac`, `mp3`, `aac`, `alac`, `vorbis`, `opus`, `wma`, or the name of one not decoded (`ac3`, `eac3`, `mp2`, `wma-drm`, ...; `wma` too for its later codecs: see `decodable`) |
  | `sampleRate` | frames a second of what `decodeAudio` gives: the decoder's rate where it differs from the container's (Opus at 48,000; HE-AAC at twice its core's rate, found from the first frame where the setup does not say) |
  | `channels` | channels of what `decodeAudio` gives |
  | `bitDepth` | bits a sample of the source, for the codecs that keep them: PCM (as stored: 8 to 32 for integers, 32 or 64 for floats, a WAV's valid bits when it states fewer), FLAC and ALAC. `null` for every lossy codec (MP3, AAC, Vorbis, Opus, AC-3, ...), which has none: its samples are the decoder's floats |
  | `frames` | frames of audio at `sampleRate`. Exact where the file counts them (WAV, AIFF, FLAC with a length, MP3 with a Xing frame count, MP4, Ogg); otherwise `duration` at the rate, rounded. `null` exactly when `duration` is |
  | `duration` | seconds: `frames` over the rate where the file counts frames; else what the container states (Matroska, ASF); else, for MPEG-TS, the audio's first and last times and the frames of its last PES packet; else, with `estimated`, what the file's size suggests (an MP3 without a frame count or a FLAC without a length at its first frame's bit rate or uncompressed, an MPEG audio Layer II file at its first frame's size, an ADTS file at the average size of the frames in 64 KB at its start, middle and end; an ADTS file of 192 KB or less has its frames counted, exactly). `null` when nothing says (a live WebM) |
  | `estimated` | `frames` and `duration` are worked out from the file's size, or (Matroska and WebM, but for FLAC, which states its length) from the segment's Duration, which is kept to a millisecond and counts the last block whole: the decoding may give more or fewer frames (an hour of ffmpeg's AAC in Matroska said 54 more than it decodes to) |
  | `decodable` | whether `decodeAudio` decodes the codec in this build |
  | `warnings` | `{ code, message }` for what the setup says will not be decoded as it was made (HE-AAC whose band replication keeps the core's rate); see **Warnings** |
  | `startOffsetUs` | where frame 0 sits on the file's own clock, in microseconds: 0 for a file that is audio alone; for MP4, MOV, M4A and 3GP the gaps the track's edit list starts with and a late first sample folded in, the same number `openDemuxer` gives the track as `startUs` (a phone's recording whose sound starts 200 ms after its picture says 200000); for ASF the first packet's time; `null` for Matroska, WebM, Ogg and MPEG-TS, where only the packets' times would say |
- **Which track.** `decodeAudio(source, { track })` and
  `probeAudio(source, { track })` take the audio track of a file that
  has several by its place among the audio tracks, from 0 (the default:
  the first); a place the file does not have is `range-invalid`.
- **Errors.** `decodeAudio` and `probeAudio` reject (or the iterator
  throws) with an `AudioDecodeError`: `code` is `codec-unsupported`
  (with `codec`), `damaged`, `not-audio`, `range-invalid` (a start or
  end that is not a time of the file) or `failed`, and `message` says
  more.
- **Where.** In every build with the audio family: the full modules,
  their fast and threaded builds, and the `sublime-audio` bundles. The
  loaders import `sublime-decode.js` for such a module: ship it beside
  them. The threaded loader runs each decoding on its conversion worker
  from start to end: the worker reads a `Blob` itself (node's
  file-backed `Blob`s, which cannot be sent, and `{ size, read }` are
  read on the page's side as the worker asks), decodes, and sends each
  chunk in a buffer of its own, transferred, never more than 8 MiB of
  chunks ahead of the caller (it waits for them to be taken). Nothing
  else goes through the page's thread, so a busy page slows only how
  fast it takes chunks, and other calls (`convert`, ...) run between
  the decoding's steps. A build without audio throws "audio is not
  decoded in this build".
- **Several at once.** Each `decodeAudio` is a reading of its own (64
  at most at once). It starts when `decodeAudio` is called and reads
  up to the description, then waits for the first step: leave it
  (`break` out of the loop, or `return()` on the iterator) to end it
  if it is not run to its end; one that is left open stays open.
  `probeAudio` closes its own.

## Fonts

A written PDF is set in the standard Helvetica and Courier, which every
viewer has and which hold Western European text (WinAnsi) only. For
anything else (Cyrillic, Greek, Arabic, Japanese, symbols) the command
line finds a font installed on the machine. The module can read no
installed fonts, and it ships none (a font for every script is many
times its size), so the page supplies them:

```js
const sublime = await Sublime.load(new URL("./sublime.wasm", import.meta.url));

// Which font file covers which scripts is the page's choice; these are examples.
const FONT_FOR = {
  Cyrillic: "fonts/NotoSans-Regular.ttf",
  Greek: "fonts/NotoSans-Regular.ttf",
  Kana: "fonts/NotoSansCJKjp-Regular.otf",
  Han: "fonts/NotoSansCJKjp-Regular.otf",
  "CJK punctuation": "fonts/NotoSansCJKjp-Regular.otf",
};
const loaded = new Set();

async function toPdf(bytes, from) {
  let result = sublime.convert(bytes, from, "pdf");
  // result.uncovered: null, or what no font covered:
  // { characters: 9,
  //   scripts: [{ script: "Cyrillic", characters: 6 }, { script: "Han", characters: 3 }],
  //   sample: "Привет日本語" }
  const scripts = result.uncovered ? result.uncovered.scripts : [];
  const wanted = new Set(scripts.map(({ script }) => FONT_FOR[script]).filter(Boolean));
  let added = false;
  for (const url of wanted) {
    if (loaded.has(url)) continue;
    sublime.addFont(new Uint8Array(await (await fetch(url)).arrayBuffer()));
    loaded.add(url);
    added = true;
  }
  return added ? sublime.convert(bytes, from, "pdf") : result;
}
```

That converts first and fetches only when the document needed a font: a
document in WinAnsi text never costs a download, and one that needs a
font is converted twice the first time. `result.uncovered` is exact for
any source format, since it is what the conversion met. To know before
converting, ask about text you already have:

```js
const need = sublime.uncovered(markdownSource); // the same shape; characters is 0 when nothing is missing
```

- **`sublime.addFont(bytes, { face = 0 })`** adds a font and returns
  `{ family, outlines, glyphs, bytes, face }` (`outlines` is `truetype`
  or `cff`). It can be called at any time: before the first conversion,
  or after many; every conversion from then on uses it. Nothing about
  earlier results changes.
- **Which fonts work.** TrueType outlines (`.ttf`, and `.otf` files that
  hold `glyf`), and CID-keyed CFF outlines (`.otf`: every CJK font, such
  as Noto Sans CJK and Source Han Sans). Collections (`.ttc`, `.otc`)
  are accepted with `face` choosing the face, from 0; the whole file is
  held for one face. Not accepted: name-keyed CFF (most Latin `.otf`
  fonts; use the `.ttf` build), WOFF and WOFF2 (decompress them first),
  and Type 1. Variable fonts are set at their default instance.
- **Refused when added, not mid-conversion.** `addFont` throws an
  `Error` whose message says why: not a font, a face the collection
  lacks, a table missing or cut short, outlines of a kind that is not
  embedded, or a subset that does not come out (the font's tables are
  read and a trial subset made before it is listed). A refused font is
  not held.
- **Several fonts, and the order.** A character in WinAnsi is set in
  the standard fonts. Any other is set in the first font, in the order
  added, that has a glyph for it. Selection is per character, by
  coverage; nothing else is weighed. So the order is yours to choose:
  add text fonts first and broad fallbacks (CJK, symbols) last, since a
  CJK font also has Latin, Greek, and Cyrillic letters in its own style;
  and for Han characters add the Japanese font before a Chinese or
  Korean one if Japanese shapes are wanted (the command line prefers
  Japanese fonts the same way, by trying them first). Code spans and
  blocks use the same fonts for what Courier lacks.
- **`sublime.fonts()`** lists what is held, in search order.
  **`sublime.clearFonts()`** drops all of them. There is no removal of
  one font: clear and add the others again. At most 64 are held.
- **Memory.** A font costs its file size in the module's memory, once:
  `addFont` copies the bytes in, the module keeps that one copy, and
  every conversion reads it in place (the `bytes` field says how much).
  The array you passed is not kept, so let it go. Adding the same file
  twice holds it once. Only the glyphs a document uses are embedded in
  its PDF (a page of Japanese adds a few kilobytes, not the font).
  `clearFonts()` frees the space for later fonts and conversions, but a
  WebAssembly memory does not shrink, so the tab's footprint stays.
- **After a crash.** A conversion that traps (`crashed: true`) replaces
  the module's instance, and the new one holds no fonts: `fonts()` is
  empty, and they must be added again.
- **`sublime.uncovered(text)`** takes a string (or UTF-8 bytes) and
  returns `{ characters, scripts: [{ script, characters }], sample }`:
  the characters a PDF would show as `?` with the fonts held now, most
  frequent script first, and the first twelve distinct ones. White space
  is not counted. Scripts are named by Unicode block: `Latin` (letters
  beyond WinAnsi), `Greek`, `Cyrillic`, `Armenian`, `Hebrew`, `Arabic`,
  `Devanagari`, `Bengali`, `Tamil`, `Thai`, `Georgian`, `Hangul`,
  `Kana`, `Han`, `CJK punctuation`, `Punctuation`, `Symbols`, `Math`,
  `Arrows`, `Emoji`, and so on (`src/io/font/script.rs` has the list),
  or `Other`. It reads text, not documents: pass a text format's source
  as it is, or a binary document's conversion to `text`. It is a guide
  before converting; `result.uncovered` is the account afterwards.
- **When a font is missing.** Each character no font covers is set as
  `?`, and the result says so three ways: `uncovered` (the same shape,
  for code), a line in `losses`,
  `9 characters no supplied font covers set as ?: Cyrillic 6, Han 3 (Привет日本語)`
  (the count, each script's share, a sample), and the end of `message`.
  The command line reports the same for a machine without a font.
- **What fonts do not fix.** Text is set glyph by glyph, left to right:
  Arabic and Hebrew are not reordered or joined and Indic conjuncts are
  not formed, whatever the font. Bold and italic text in a supplied font
  is set in the one face given.

The page must be served over HTTP(S), not opened from disk, because
browsers refuse to fetch a module from `file://`. Any static host works;
no server code is involved.

## Video and audio files

MP4, MOV, M4A, 3GP, Matroska, WebM, Ogg, Opus files, FLAC files and MPEG
transport streams are converted without decoding: the tracks' packets
are copied and a new container is written around them, so the
conversions here are the ones that need no codec, and they run at the
speed of copying memory. `formats()` lists the containers (3GP and
MPEG-TS are read only) and `convert` takes them like any other format:

```js
sublime.convert(bytes, "mov", "mp4");                          // change the container
sublime.convert(bytes, "mkv", "mp4");                          // Matroska into MP4, streams copied
sublime.convert(bytes, "webm", "mp4");                         // a recording into MP4 (VP8, VP9, AV1, Opus)
sublime.convert(bytes, "ts", "mp4");                           // a broadcast or camera stream
sublime.convert(bytes, "mp4", "mkv");                          // and back
sublime.convert(bytes, "mp4", "m4a");                          // the audio alone
sublime.convert(bytes, "webm", "opus", { noVideo: true });     // the Opus track, as an .opus file
sublime.convert(bytes, "mp4", "mp4", { noAudio: true });       // mute
sublime.convert(bytes, "mp4", "mp4", { stripMetadata: true }); // no GPS, device, dates, tags
sublime.convert(bytes, "mp4", "mp4", { rotate: 90 });          // turn the picture (metadata only)
sublime.convert(bytes, "mkv", "webm", { start: 12.5, end: "1:30" }); // cut, from the key frame before
sublime.convert(bytes, "mov", "mp4", { layout: "fragmented" }); // for Media Source Extensions
sublime.convert(bytes, "mkv", "vtt");                          // its subtitles, for a <track> beside the video
sublime.convert(bytes, "srt", "vtt");                          // a subtitle file into the other kind
sublime.convert(bytes, "mp4", "mp4", { subtitles: [{ file: "film.en.srt", bytes: srt }] }); // a subtitle file put in
sublime.convert(recording, "webm", "webm");                    // a MediaRecorder file gets its index and length
```

Not every container holds every codec: WebM holds VP8, VP9, AV1, Opus
and Vorbis; an Opus file one Opus stream; MP4 has no place for Vorbis,
Theora or MPEG-2 video. Subtitles of text go with the video between all of
them, rewritten as the target holds them (`DOCS/formats/subtitles.md`);
subtitles that are pictures (PGS, VobSub) stay in Matroska. A copy never re-encodes, so a file with a video, audio or
subtitle stream the target cannot hold is **refused**, before anything
is written: `status` is `failed` and `error` says which streams and what
holds each (see Errors below). A whole stream does not vanish unasked: a
page that only checks `status.startsWith("converted")` never ships a
video without its picture or its sound. To go ahead anyway, leave the
stream out (`noVideo`, `noAudio`, `noSubtitles`, `audioTrack`) or pass
`dropUnsupported: true`, which drops each such stream and reports it in
`losses` ("track 2 (audio, vorbis) was dropped: mp4 does not hold it").
Two things are left out without being asked, each with its loss, because
the target says so by what it is: pictures and subtitles from a file that
is sound alone (`m4a`, `opus`, `flac`, and `ogg` as written here: "the
video track (h264) was left out"), and data tracks (timecode, timed
metadata). Chapters and attached files outside Matroska are a loss each.

The options are one set for every container (`formats()` describes
each, as for any format; a name may be written `noAudio` or
`"no-audio"`):

| Option | Type | Does | Where |
|---|---|---|---|
| `no-audio` | boolean | leaves the audio tracks out | every container that holds video |
| `no-video` | boolean | leaves the video tracks out (writing `m4a` does it by itself) | the same |
| `no-subtitles` | boolean | leaves the subtitle tracks out; chapters are not subtitles and stay where the target holds them | the same |
| `audio-track` | integer, from 1 | keeps only that audio track | all |
| `drop-unsupported` | boolean | drops each video, audio or subtitle stream the target cannot hold, with a loss, where the copy is otherwise refused | all |
| `subtitle-track` | integer, from 1 | which text subtitle track to take out; the first when absent | a video into `srt` or `vtt` |
| `strip-metadata` | boolean | leaves out tags, cover art, creation dates, names, chapter titles, timed-metadata tracks | all |
| `start`, `end` | time: seconds, or `"[h:]m:s"` | the stretch kept; the picture starts at the key frame at or before `start` (up to one group of pictures early), Opus is cut to the sample, and the output's times start at zero | all, but not into MP4, MOV or M4A from another family: convert first, then cut |
| `rotate` | `90`, `180`, `270` | turns the picture clockwise, on top of any turn it has; no frame is touched | into MP4 and MOV |
| `subtitles` | array of files, see Subtitle files below | puts each in as a subtitle track | into MP4, MOV, Matroska and WebM, from any container but an MP3 or ADTS file |
| `layout` | `faststart`, `end`, `fragmented` | where the index goes: first (the default within MP4, MOV, M4A, so the file plays as it downloads), last, or in pieces | into MP4, MOV, M4A; from Matroska, WebM, Ogg or MPEG-TS the index is written last (or in pieces), and converting the result into its own format moves it to the front |

An option a conversion does not use comes back as a warning (`rotate
has no effect on mkv -> webm`). A file converts into its own format,
with any of these or none. A track left out, tags removed and a cut
come back in `losses` (the status is `converted-with-loss`), as a resize
does. `DOCS/formats/mp4.md`, `matroska.md`, `ogg.md` and `mpegts.md`
have what is read and written and what is not, and
`DOCS/formats/media.md` how the containers meet.

### Subtitle files

`subtitles` puts subtitle files into the video written, a track each, in
`convert` and `remux` alike, as the command line's `--subtitles` does:

```js
const out = await sublime.remux(film, "mov", "mp4", {
  subtitles: [
    { bytes: srtFile, language: "en", name: "English", default: true }, // a File: its name is known
    { file: "film.pt-BR.vtt", bytes: vttBytes },                        // the language from the name
  ],
});
```

- `file`: the file's name. Its extension says what the file is (`srt`,
  `vtt`, `ass`, `ssa`; WebVTT and SubStation Alpha are known by their first
  bytes too), and messages, warnings and losses name it. A `File` given as
  `bytes` has its own.
- `bytes`: a typed array, an `ArrayBuffer`, or the file's text as a string;
  in `remux` a `Blob` or a `File` as well, which `convert` does not wait for.
- `language`, `name`, `default`, `forced`: what is said of the track, as
  `createMuxer`'s `subtitles` take them. Without a `language` the part of
  the name before the extension gives it when it is one (`film.en.srt`,
  `film.en.forced.srt`).

The files' tracks come after the source's own; `noSubtitles: true` leaves
those out and keeps the files'. Times are the source's: a cut takes the cues
with it. MP4 and MOV get timed text (`tx3g`), WebM WebVTT, Matroska each
file's own kind (SubStation Alpha as SubRip). What a file loses on the way
is in `losses`, after its name (`"film.ass: ..."`). An entry of the wrong
shape throws a `TypeError` that names it (`remux` rejects); a file that is
no subtitles, or a `language` that is none, is a `failed` result. A target
without subtitles (`m4a`, `ogg`) takes none and says so in `warnings`. Cues
made on a page rather than read from a file go in with `createMuxer` (see
"Subtitle tracks").

### Errors

A failed conversion has `status: "failed"` and its reason in `message`,
for a person. One failure also comes as data, in `error`, for the page
to act on; `error` is `null` otherwise (and after any conversion that
worked). `convert` and `remux` report it alike, on both loaders:

```js
const out = sublime.convert(bytes, "mkv", "webm");
// out.status === "failed"
// out.message === "webm cannot hold track 1 (video, h264; mkv, mp4 and mov can). Streams are copied, ..."
// out.error === {
//   code: "stream-unsupported",
//   target: "webm",
//   streams: [{ index: 0, kind: "video", codec: "h264", holdableIn: ["mkv", "mp4", "mov"] }],
// }
if (out.error?.code === "stream-unsupported") {
  // Offer what holds everything, or to go ahead without those streams:
  const kinds = new Set(out.error.streams.map((stream) => stream.kind));
  const dropped = sublime.convert(bytes, "mkv", "webm", { dropUnsupported: true });
  // or { noVideo: kinds.has("video"), noAudio: kinds.has("audio"),
  //      noSubtitles: kinds.has("subtitle") }; or re-encode.
}
```

- `code`: `"stream-unsupported"`, or `"no-streams"` when
  `dropUnsupported` dropped what the target cannot hold and that left
  nothing to write (`webm` with VP9 and Vorbis into `m4a`; `streams` are
  then the streams dropped). Codes are stable: match on them, not on the
  message.
- `target`: the id of the format that was to be written.
- `streams`: **every** stream the target cannot hold that the options
  had not left out, in the file's order. For each: `index`, its place
  in what `probe` lists (`probe(file).tracks[index]`, from 0; the
  message counts from 1); `kind`, `"video"`, `"audio"` or `"subtitle"`;
  `codec`, as `probe` names it (`"h264"`, `"vorbis"`, `"text"`, or
  `"mkv:V_MPEG2"` and `"mp4:xxxx"` for one without a short name); and
  `holdableIn`, the ids of the containers written here that hold the
  stream as it is, empty when none does.

Nothing is written of a refused copy. The message names the options
as a page passes them (`noVideo`, `noAudio`, `noSubtitles`,
`dropUnsupported`). On the
command line the same refusal, naming its flags (`--no-video`), is exit
code 1 with the message, and with `--log-format json` an
event beside the error: `{"event":"streams_unsupported","converter":
"mkv-to-webm","code":"stream-unsupported","target":"webm","streams":
[{"index":0,"kind":"video","codec":"h264","holdable_in":["mkv","mp4",
"mov"]}],"message":"..."}`.

`convert` holds the input and the output in the module's memory, as it
does for every format: a 1.5 GB video needs about 3 GB of it, more than
a module can address comfortably (a 946 MB Matroska file does not
convert: the module runs out of memory at about 4 GB). `remux`, below,
makes the same file without bringing the source in, out of MP4, MOV,
M4A, 3GP, Matroska, WebM, Ogg, Opus files and MPEG-TS:

```js
// Matroska to MP4: streams copied, the file never in the module's memory.
const out = await sublime.remux(file, "mkv", "mp4");
if (out.status.startsWith("converted")) {
  download(out.blob, "film.mp4"); // in Firefox, a large file: blob: false and writeTo (below)
  // out.losses: chapters, attachments, where subtitles stood, when it had any
}
```

### Large files: `remux` and `probe`

`convert` takes the whole file into the module's memory and gives the
whole result back, which a 1 GB video does not allow. `remux` does the
same conversions on a file that stays where it is:

```js
const file = input.files[0];                       // a File: nothing is read yet
const out = await sublime.remux(file, "mov", "mp4", { "strip-metadata": true });
if (out.status.startsWith("converted")) {
  download(out.blob, "clip.mp4");                  // a Blob of the new file
}
```

What is read of the file depends on what it is. MP4, MOV, M4A and 3GP
have an index, and a copy out of one into another of them is planned
from it; Matroska, WebM, Ogg, MPEG-TS and FLAC have none to plan from
(see "Files without an index", below) and are read through, and so is
a copy out of MP4, MOV, M4A or 3GP into those (its index first, then
its samples).

For MP4, MOV, M4A and 3GP the module reads only the file's index (some
kilobytes to a few megabytes, wherever in the file it lies: `remux` asks
for the ranges it needs with `file.slice`). The result is a plan:
`out.pieces`, the new file in order, each piece either bytes written here
(the new index) or `{ offset, length }`, a range of the source. `out.blob`
is that plan as a `Blob` whose ranges are slices of the source file.
Making it copies nothing; the browser reads the source only when the
blob is downloaded, uploaded, or written, and then from disk to its
destination. A gigabyte is "converted" in the time it takes to read its
index, in a few megabytes of memory, on the page's main thread if you
like.

- `source`: a `Blob` (a `File`), or `{ size, read(offset, length) }`
  whose `read` returns a `Uint8Array` or a promise of one (an OPFS
  handle, a `fetch` with a `Range` header, a file in node).
- `from`, `to`, `options`: as `convert`'s. Between MP4, MOV, M4A and
  3GP, `layout: "fragmented"` is not planned (its pieces interleave and
  must be written): `failed`, with a message; use `convert`, or the push
  muxer.
- Out of MP4, MOV, M4A or 3GP into Matroska, WebM, Ogg, Opus or FLAC,
  the copy is read through as below: the index is read where it lies,
  then the samples. Not M4A into FLAC: with the audio family that is
  the audio pair's (`status: "no-path"`; `convert` does it).
- The result: `{ status, message, warnings, losses, crashed, pieces,
  size, blob, writeTo }`. `blob` is null when the source was not a
  `Blob`. `await out.writeTo((bytes, position) => ..., chunkBytes)` reads
  the source a piece at a time (4 MiB by default) and hands each over
  with where it belongs: for an OPFS `FileSystemSyncAccessHandle`
  (`handle.write(bytes, { at: position })`), a `WritableStream`, or node.
- The index is first by default, so the file plays while it downloads;
  no second pass is needed for it, since the plan knows every size
  before anything is written.

`await sublime.probe(source)` reads the same index and says what the
file holds, for a page to show before it offers anything:

```js
{ brand: "isom", fragmented: false, duration: 62.4,
  tracks: [
    { id: 1, kind: "video", codec: "h264", duration: 62.4, samples: 1872, keyframes: 32,
      language: "und", enabled: true, width: 1920, height: 1080, rotation: 90 },
    { id: 2, kind: "audio", codec: "aac", duration: 62.4, samples: 2926, keyframes: 2926,
      language: "eng", enabled: true, sampleRate: 48000, channels: 2 } ],
  tags: { TITLE: "...", LOCATION: "+48.8577+002.2950/", MAKE: "..." }, pictures: 0 }
```

A track of `kind: "subtitle"` has `chapters` too: `true` for the text that
names an MP4's or a MOV's chapters, which is no subtitles and which a
list of them should leave out (`openDemuxer`'s tracks say the same), and
`false` for subtitles.

`codec` is one of `h264`, `hevc`, `av1`, `vp9`, `vp8`, `aac`, `opus`,
`mp3`, `flac`, `alac`, `ac3`, `eac3`, `vorbis`, `pcm`, `text`, `webvtt`,
or `mp4:<type>` or `mkv:<CodecID>` for one the module has no name for.

`probe` also reads Matroska, WebM, Ogg (and Opus), FLAC and MPEG-TS
files, told by their first bytes. Those have no index, so it reads from
the front as far as the headers go (a quarter of a megabyte at a time;
for MPEG-TS, until every stream has shown its configuration) and
answers with what they state: `brand` is `"matroska"`, `"ogg"`,
`"flac"` or `"mpegts"`; `duration` is the file's when it states one,
else `null`; and a track has `id`, `kind`, `codec`, `language`,
`enabled` and its size, its rate and channels or `chapters`, but no `duration`,
`samples` or `keyframes` (those would take reading the whole file).
It rejects for anything else.

Fragmented sources (a `MediaRecorder` file, a DASH download) are read
too; each fragment's index is one more small read, so a long one takes a
moment to plan.

#### Files without an index: Matroska, WebM, Ogg, MPEG-TS, FLAC

A Matroska file's index (its Cues) is optional and a browser's recording
has none; Ogg and MPEG-TS have none at all. So `remux` reads such a
file through, once, front to back, four megabytes at a time
(`file.slice`), with the demuxer and the muxer `convert` runs. The
module holds two such slices at most and what the new file's index takes
(an MP4's sample tables, Matroska's cues): 15 to 61 MB in all, by the
number of packets and not the file's bytes (17 MB for a gigabyte of
1080p, 55 MB for two hours of 480p;
`DOCS/benchmarks/mkv-remux-wasm.md`).
What comes out is **byte for byte what `convert` writes** for the same
file and options, with its `status`, `message`, `warnings` and `losses`:

```js
await sublime.remux(file, "mkv", "mp4");                      // Matroska into MP4
await sublime.remux(file, "webm", "mp4");                     // a recording into MP4
await sublime.remux(file, "webm", "webm");                    // a recording gets its index and length
await sublime.remux(file, "mkv", "webm", { start: 12.5, end: "1:30" }); // cut
await sublime.remux(file, "webm", "opus", { noVideo: true }); // the sound alone
await sublime.remux(file, "ts", "mp4");                       // a broadcast or camera stream
await sublime.remux(file, "opus", "m4a");                     // Ogg Opus into M4A
await sublime.remux(file, "mp4", "mkv");                      // MP4 into Matroska
await sublime.remux(file, "mov", "webm", { noAudio: true });  // a phone's VP9 into WebM
await sublime.remux(file, "flac", "mkv");                     // a FLAC file into Matroska
await sublime.remux(file, "flac", "m4a");                     // ... or into M4A (the FLAC frames, in every module)
await sublime.remux(file, "mp3", "mp4");                      // an MP3 file's frames into MP4, MOV, M4A or Matroska
await sublime.remux(file, "aac", "mkv");                      // an ADTS stream's too
```

An MP3 or ADTS file (modules with the audio family) is read twice before
the first byte is written out, once to count its frames: `out.read` is
about twice its size.

An MP4, MOV, M4A or 3GP file is read by its index: its boxes where
they lie (the index may be at the end), 64 KB at a time, then its
samples by their offsets, four megabytes at a time; the slices that
hold each track's next sample are kept, so a file whose sound is
stored after its pictures is not read twice. Into Matroska or WebM a
sample of 4 KB and more is a slice of the source in the new file and
does not pass through the module (the slices read are for the smaller
samples around it). A copy that leaves tracks out (`noVideo`, the
pictures of a sound-only target such as `ogg` or `opus`, `noAudio`, an
`audioTrack`) reads the kept tracks' samples alone, by the index: each
read is a run of them, across what lies between when it is under 64 KB
(a film's pictures are larger, and are not read). A FLAC file is read
through, and its frames are slices of the source in a Matroska, MP4 or
M4A file.

A FLAC file cut into FLAC (`start`, `end`) is cut to the sample: the
start is found as `decodeAudio` finds it (the seek table, then a
bisection on frame headers), so only the frames of the span are read;
the frames at its two edges are decoded and the samples kept encoded
again, losslessly, at the stream's bits, rate and channels, and every
frame between is copied with its audio as it is (each header numbered
for the new stream, from zero). The stream description says the new
length and the MD5 signature of the samples kept, and a warning says
what was done (`the FLAC is cut to the sample, from 61.250000 s to
62.500000 s ...`). A module without the audio family has no FLAC codec:
there the cut keeps whole frames, and the warning says where they lie.

From `mkv`, `webm`, `ogg`, `opus`, `ts`, `flac`, `mp4`, `mov`, `m4a`
and `3gp`, into every container
`convert` takes them to (`mkv`, `webm`, `ogg`, `opus`, `flac`, `mp4`,
`mov`, `m4a`, as far as the codecs allow), with every option, and with
`convert`'s refusals: a file with a stream the target cannot hold is
refused before anything is made, with the same `out.error`
(`stream-unsupported`), unless `dropUnsupported` is set; a cut into
MP4, MOV or M4A is refused (cut into
`mkv` or `webm`, or copy first and cut the MP4, which `remux` then does
from its index), and `layout: "faststart"` into them warns that the
index is written last (`remux` the result from `"mp4"` to `"mp4"` to
move it to the front: that copy is planned from the new index and reads
nothing else).

The result has the same fields, used a little differently:

- **A `Blob` source: `out.blob` is the new file**, put together as the
  source is read. Frames of a Matroska or WebM source of 4 KB and more
  are slices of the source (they lie in it whole, laced or not): 98% of a
  1080p film of a gigabyte, in 36,000 slices. Everything else is bytes
  the module made and handed over four megabytes at a time, each batch a
  `Blob` of its own that the browser keeps where it keeps blobs (on disk,
  when they are many): the index, the block headers, the sound, small
  pictures, and all of an Ogg or MPEG-TS source, whose packets lie in
  pieces across pages and transport packets (and a transport stream's
  video is rewritten on the way). `options.sliceBytes` moves the 4 KB
  line: lower, and more of the file is slices of the source (every slice
  is a `Blob` to the browser: a two-hour film has 216,000 pictures);
  higher, and more of it is copied (`out.ranges` and `out.rangeBytes`
  say how it fell). Frames that lie end to end in the source and in the
  new file (the frames of a laced block, a run that falls across two
  reads) are one slice. `out.pieces` is empty: the pieces went into the
  blob as they were made.

  **In Firefox, write a large result with `blob: false` and `writeTo`,
  not `download(out.blob)`.** A video's frames are separated by headers
  in the source, so its blob is thousands of slices (a gigabyte of
  Matroska into MP4: one a frame of 4 KB and more), and Firefox copies a
  `Blob` of that many slices of a file whole into its parent process
  when it is given a URL (`URL.createObjectURL`, which `download` and a
  `<video>` use): a gigabyte more of memory for a gigabyte's file. A blob
  of a few slices costs it nothing, and Chrome and Safari neither. Write
  the file to the origin's storage as below and hand that `File` on, or
  set `sliceBytes` higher to copy more of the file into the blob instead.
- **`{ size, read }`, or `options.blob: false`: nothing is made yet.**
  The first pass only measures: `out.size`, `status`, `losses` and
  `warnings` are known, `out.blob` is null. `await out.writeTo(write,
  chunkBytes)` then reads the source a second time and writes the file
  as it is made, in order from the first byte to the last, never holding
  more than a few megabytes. This is the way to write a large file
  somewhere on a phone:

  ```js
  const out = await sublime.remux(file, "mkv", "mp4", { blob: false });
  const handle = await (await navigator.storage.getDirectory()).getFileHandle("film.mp4", { create: true });
  const writable = await handle.createWritable();
  await out.writeTo((bytes) => writable.write(bytes));
  await writable.close();
  download(await handle.getFile(), "film.mp4");        // a File on disk
  ```

  With a `Blob` source and no `blob: false`, `writeTo` reads `out.blob`
  back instead.
- `out.read` is how many bytes of the source the first pass read (the
  file's length, or less when a cut ends early) and `out.held` the most
  of it the module held at once.

Reading is the cost: the copy takes the time it takes the browser to
read the file once (twice with `writeTo` and no `Blob`), 4 MiB at a
time with the next 4 MiB read while the module works (with
`FileReaderSync` in a worker), and the module keeps up with any disk.
Each block is read with `arrayBuffer()` into a buffer of its own, as
`decodeAudio` reads, not with a BYOB reader into one buffer used again
as 1.4.1 read: in Chrome 158 a BYOB read of a `Blob` was seen to never
settle, at random, hundreds of reads into a file. The cost is a
block's garbage a read through, two blocks alive at once. Under node
(measured in 1.4, reading into one buffer), a 946 MB Matroska file is
measured in 0.36 s and written to MP4 in 0.7 to 0.9 s more, in 26 MB of the
module's memory; `convert` cannot hold that file at all.

`remux` and `probe` on one module take turns: a second call waits for
the first, and so does a `writeTo` that reads the source again. Calling
`remux` from inside a `writeTo` callback of the same module would wait
for itself.

### Packets for WebCodecs: `openDemuxer`

`remux` copies a file and `probe` names what is in it; a player or an
editor that decodes with WebCodecs needs the packets themselves and an
index to seek by. `openDemuxer` reads a file's index and nothing else,
describes each track as WebCodecs wants it configured, and hands out
packets by number:

```js
const demuxer = await sublime.openDemuxer(file, { onIndexProgress: (read, total) => bar(read / total) });
const video = demuxer.tracks.find((track) => track.kind === "video");

const decoder = new VideoDecoder({ output: show, error: console.error });
decoder.configure({ codec: video.codecString, description: video.description ?? undefined,
  codedWidth: video.codedWidth, codedHeight: video.codedHeight });

const index = await demuxer.index(video.id);       // typed arrays, the whole track
const from = index.keyframes[3];                   // a sync sample
for (const { sample, data } of await demuxer.read(video.id, from, 60)) {
  decoder.decode(new EncodedVideoChunk({
    type: index.flags[sample] & 1 ? "key" : "delta",
    timestamp: (index.dts[sample] + index.ptsOffset[sample] - index.startTicks) * 1e6 / index.timescale,
    duration: index.duration[sample] * 1e6 / index.timescale,
    data, transfer: [data.buffer],
  }));
}
demuxer.close();
```

- **What is opened.** MP4, MOV, M4A and 3GP, plain and fragmented (one
  index across the fragments); Matroska, WebM and MPEG-TS (`.ts`, and
  `.m2ts`'s 192-byte packets), which keep no index of their samples and
  are read through for one ("Files without an index", below: the same
  calls, and what differs). Ogg and FLAC files are not opened:
  `DemuxError` with `code: "container-unsupported"` and `container`.
  `source` is a `Blob` (a `File`) or `{ size, read(offset, length) }`,
  as `remux` takes it.
- **Where.** In every build with the media family: the full modules,
  their fast and threaded builds, and the `sublime-media` bundles, on a
  page or in a dedicated worker (where a `Blob` is read with
  `FileReaderSync`). The threaded loader keeps the index on its
  conversion worker, a call a message; packets are read from the source
  on the thread that asked and never go through the module at all
  (those of a transport stream do: the module puts them together).
- **What is read.** The index: `moov` wherever it lies, and for a
  fragmented file every `moof` (the top-level boxes are walked by their
  headers, the media passed over: one read a fragment, about 4 KB). An
  hour of 1080p in one piece is three reads and 3.5 MB; in 1,800
  fragments, 1,801 reads and 7 MB. `onIndexProgress(read, total)` says
  how far into the file the walk has come.
- **Times** are whole numbers in the track's own `timescale`; divide to
  get seconds. `startUs` alone is in microseconds, on the movie's clock.

The demuxer itself:

| Field | What it is |
|---|---|
| `container` | `"mp4"` (MP4, M4A, 3GP), `"mov"`, `"matroska"`, `"webm"` or `"mpegts"` |
| `brand` | the file's major brand (`isom`, `qt`, `mp42`, ...); Matroska's document type; `""` for a transport stream |
| `indexComplete` | the whole index is in hand: always, but for a Matroska, WebM or MPEG-TS file opened with `index: "lazy"` and not read through yet |
| `fragmented` | the samples are indexed by movie fragments |
| `duration`, `timescale`, `durationTicks` | the movie's length in seconds, and its own clock and length in it |
| `creationTime` | when the file says it was made, ISO 8601, or `null` |
| `indexAtFront` | `moov` lies before the media: the file plays while it arrives |
| `tags`, `pictures` | as `probe` gives them |
| `warnings` | `{ code, message }[]`: `truncated` (the file was cut short: each track's index stops at its last whole sample, or before the last fragment whose index is cut), `track-skipped`, `transform` (a display matrix that is not a turn or a flip), `note` |
| `tracks` | below; timecode and timed-metadata tracks are left out |

A track (`DemuxTrack`):

| Field | What it is |
|---|---|
| `id` | the container's number for the track: what `index` and `read` take |
| `kind` | `"video"`, `"audio"` or `"subtitle"` |
| `codec` | `probe`'s name: `h264`, `hevc`, `av1`, `vp9`, `vp8`, `aac`, `opus`, ..., or `mp4:<type>` |
| `codecString` | RFC 6381, from the stream's own configuration: `avc1.640028` (`avc3.` for that sample entry), `hvc1.2.4.L120.90` (profile space and profile, the compatibility flags, tier and level, the constraint bytes; `hev1.` for that entry, Dolby Vision's `dvh1`/`dvhe` as `hvc1`/`hev1`), `av01.0.08M.10.0.110.09.16.09.0` (the colour part only when the sequence header states one), `vp09.00.40.08` (`.01.01.01.01.00` and the like after it when the record says other than 4:2:0 BT.709 narrow range), `vp8`, `mp4a.40.2` (`.5`, `.29` for HE-AAC stated outright), `opus`, `flac`, `alac`, `mp3`, `ac-3`, `ec-3`, `pcm-s16` and its kin; the sample entry's type for a video codec with no name here (`apch`); `""` where there is none |
| `description` | WebCodecs' `description`, a `Uint8Array`: the `avcC`, `hvcC` or `av1C` payload, VP9's `vpcC` record after its version and flags (WebCodecs needs none), the AudioSpecificConfig, the `OpusHead`, FLAC's `fLaC` and metadata blocks; `null` where the codec has none |
| `timescale` | ticks a second of the track's times |
| `sampleCount`, `keyframeCount` | samples, and those the container calls sync samples |
| `bitrate` | bits a second over the track's length, or `null` |
| `durationTicks` | the sum of the samples' durations |
| `language`, `name` | when stated (`language` is left out for `und`; `name` is the track's `name` atom or its handler's name) |
| `enabled` | the track header's flag |
| `edits` | the edit list: `{ mediaTicks, durationTicks, rate }`, all in the track's timescale; `mediaTicks` is -1 for a gap |
| `default`, `forced` | a subtitle track's: shown unasked; shown with subtitles off |
| `chapters` | a subtitle track's: it is the text that names an MP4's chapters, not subtitles |
| `startUs` | where the track's first presented sample sits on the movie's clock, in microseconds: the gaps its edit list starts with, and how far its first sample lies past the media time the list plays from. A track without an edit list starts at its first sample's time. What `probeAudio` gives as `startOffsetUs` for the same track |

A video track also has:

| Field | What it is |
|---|---|
| `codedWidth`, `codedHeight` | the sample entry's size |
| `displayWidth`, `displayHeight` | the clean aperture (`clap`) stretched by the pixel's shape, before any rotation |
| `pixelAspect` | `[across, down]`: `pasp`, else the stream's own (the SPS), else `[1, 1]` |
| `rotation`, `flip` | from the track header's matrix: quarter turns clockwise (0, 90, 180, 270), and a mirroring left to right done before them |
| `matrix` | only when the matrix is neither: its nine numbers as real numbers |
| `frameRate` | `{ num, den }`, exact, when every frame but the last lasts the same; else `null` |
| `vfr`, `minFrameTicks`, `maxFrameTicks` | whether frame lengths differ, and the shortest and longest (the last frame left out, as for `frameRate`) |
| `profile`, `level` | `"High"`, `"Main 10"`, `"Main"`, `"Profile 0"`; the level as a number (4.1) |
| `bitDepth`, `chroma` | 8, 10 or 12; `"420"`, `"422"`, `"444"` (`"400"` for no chroma) |
| `interlaced` | H.264: the stream may hold fields (`frame_mbs_only_flag` 0); HEVC: an interlaced source or field sequences |
| `colour` | `{ primaries, transfer, matrix, fullRange }`, H.273 code points, from `colr` (`nclx`, `nclc`), else the stream's (the SPS's VUI, the AV1 sequence header, the VP9 record); `null` when neither says |
| `hdr` | `null`, or `{ kind, masteringDisplay?, maxCll?, maxFall?, dolbyVision? }`: `kind` is `"pq"` or `"hlg"` by the transfer characteristic, `"dolby-vision"` when the entry has `dvcC`, `dvvC` or `dvwC` (then `dolbyVision: { profile, level, compatibility }`). `masteringDisplay` is ten numbers: the chromaticities of red, green, blue and white (x then y), then the brightest and darkest light in cd/m². From the `mdcv`/`clli` (or `SmDm`/`CoLL`) boxes, the messages in the configuration record, or, when those have none, the start of the first key sample (one read of 4 KB when the file is opened) |
| `maxReorder` | what the stream's parameter set allows of reordering (`max_num_reorder_frames`, `sps_max_num_reorder_pics`), or `null` |
| `hasBFrames` | some sample is shown before one decoded before it |
| `closedGops` | no picture after a sync sample is shown before it, by the container's flags and the times. HEVC's decodable leading pictures count against it: `index` with `flags: "all"` tells those apart |

An audio track also has `sampleRate` and `channels` (an AAC track's from
its AudioSpecificConfig, the extension's rate where band replication is
stated outright), and `encoderDelay` and `padding` in samples: the
edit list's media time and what the list leaves unplayed at the end,
else iTunes' `iTunSMPB`, else Opus's pre-skip, else 0.

**`await demuxer.index(trackId, { flags })`** is the whole track, in
decode order (`SampleIndex`):

| Field | What it is |
|---|---|
| `count`, `timescale` | samples, and the ticks a second of the times |
| `offset` | `Float64Array`: where each sample's bytes start in the file (exact below 2^53); -1 for a sample that is not one run of bytes (every sample of a transport stream; a Matroska track whose frames are stored stripped of their first bytes or deflated) |
| `size` | `Uint32Array`: its bytes. `offset` and `size` are the sample exactly: a group read with one `Blob.slice` is its packets end to end where they are stored so |
| `dts` | `Float64Array`: decode times, rising |
| `ptsOffset` | `Int32Array`: presentation time less decode time |
| `duration` | `Uint32Array` |
| `flags` | `Uint8Array`, the bits below |
| `keyframes` | `Uint32Array`: the samples with flag 1, ascending |
| `startTicks` | the media time presentation starts from (the first edit that plays; 0 without an edit list): take it off a presentation time so the first frame shown is at 0 |
| `presentedTicks` | the length presented: that edit's, or the media's from `startTicks` on |
| `reorderDepth` | the most samples that come before a sample in decode order and after it in presentation order, counted over the track (and no less than the stream's own `maxReorder`); 0 when nothing is reordered |
| `flagsFrom` | `"container"`, `"keys"` or `"all"`: how far the flags were checked |

| Flag | Meaning |
|---|---|
| 1 | sync: decoding can start here and everything shown from here on decodes (an IDR picture, a key frame) |
| 2 | a key that does not start a closed group: an H.264 intra picture with a recovery point of zero frames, an HEVC clean random access picture with skipped leading pictures, an AV1 or VP9 intra-only frame or an AV1 key frame not shown yet. Never with 1 |
| 4 | a leading picture that needs the group before its key: skipped when decoding starts at that key |
| 8 | no other picture refers to it: it may be dropped |
| 16 | damaged or missing: no bytes, or bytes that are not a picture |

How the flags are found, and what `flags` costs:

- `"container"`: nothing is read. Flag 1 is the sync sample table
  (`stss`; a fragment's sample flags); `sdtp` and the fragments' flags
  give 4 and 8; the `rap ` and `sync` sample groups and QuickTime's
  partial sync samples give 2. The times add what they prove: a sample
  shown before the key it follows is a leading picture, and an H.264
  "sync sample" with such pictures after it cannot be an IDR picture, so
  it is made 2 and they 4. (ffmpeg lists every recovery point of an
  open-GOP H.264 stream as a sync sample; Chrome refuses to start
  decoding at one.) An HEVC sync sample is believed at this level:
  its decodable leading pictures are shown before it too, so the times
  do not tell a clean random access picture from an IDR one. For AV1
  and VP9 the file's word that a sample is
  droppable is not taken: a sample may hold frames that are not shown
  and that later ones refer to.
- `"keys"`, the default: the first bytes of every sample the container
  calls a key are read (512 bytes or so each: 1,800 reads and 0.9 MB for
  an hour with a key every two seconds), and its first slice or frame
  header decides: H.264 NAL unit type 5 is 1, another type with a
  recovery point message of zero frames and an I slice is 2, anything
  else is not a key; HEVC IDR and BLA types are 1 and CRA is 2, made 1
  when no picture after it is shown before it; AV1 by `frame_type` and
  `show_frame`; VP9 by its frame header. Leading pictures are still told
  by the times (for HEVC that marks decodable ones too).
- `"all"`: the first bytes of every sample are read, which for a file
  whose samples lie close together is the file read through once (an
  hour of 1080p at 5 Mb/s: 2.2 GB in 554 reads). It adds flag 8 from the
  streams (H.264 `nal_ref_idc` 0, HEVC sub-layer non-reference pictures
  of the highest sub-layer, a shown VP9 frame that refreshes nothing),
  HEVC's skipped leading pictures (RASL) told from its decodable ones
  (RADL), and keys the container does not mark.

The same object is given again for the same track until more is asked
of the flags; its arrays are yours (each has a buffer of its own, so any
can be transferred; an index given away is made again when asked for).

**`await demuxer.read(trackId, first, count)`** resolves to packets
`first` to `first + count - 1` in decode order, fewer where the track
ends: `{ sample, data }`, `data` a `Uint8Array` with a buffer of its
own (transfer it). The bytes are the file's, which for these containers
is what WebCodecs takes with the track's `description`: H.264 and HEVC
NAL units with their lengths before them, AV1 temporal units of sized
OBUs, VP8 and VP9 frames (superframes whole), raw AAC access units, Opus
packets. Samples that lie within 64 KB of one another are read with one
read of the source and cut apart.

- **Subtitles.** `cues(trackId)` resolves to the cues of a subtitle track
  in order of their start: `{ startUs, endUs, text, markup, id, settings }`,
  on the movie's clock. `text` is plain; `markup` is the same as WebVTT cue
  text, with its bold, italic, underlined and coloured parts; `id` and
  `settings` are WebVTT's, empty from anything else. Timed text (`tx3g`,
  QuickTime's `text`), WebVTT, SubRip and SubStation Alpha
  are read; a track of pictures rejects with `codec-unsupported`. They are
  what a muxer's `addCues` takes. `read` gives a track's packets as they are
  stored, but a Matroska WebVTT track's as WebM has them.
- **Memory.** The module keeps the file's index, 25 bytes a sample (to
  check flags and to say where packets lie): 7 MB for an hour of 30
  frames a second with its sound. A `SampleIndex` is 29 bytes a sample
  and `keyframes`. `read` holds the packets asked for and the gaps
  between them while they are cut, nothing after. `close()` lets the
  module's copy go.
- **Errors.** `openDemuxer`, `index` and `read` reject with a
  `DemuxError`: `code` is `damaged` (the file is not what it says: no
  index, boxes that do not add up, a Matroska file without tracks, a
  transport stream without a program), `not-video` (not a file told
  apart here), `container-unsupported` (with `container`: `ogg`,
  `flac`), `codec-unsupported` (with `codec`: `cues` of a track that is
  not text) or `failed` (an encrypted file, a reference movie, a
  track whose samples change description part way, a file none of whose
  tracks can be read, a demuxer that is closed). A track of any codec
  is handed out as it is stored, and `VideoDecoder.isConfigSupported`
  says what the browser decodes. A track id the file does not have and a
  `first` or `count` that is not a whole number are `RangeError`s.

#### Files without an index: Matroska, WebM, MPEG-TS

A Matroska or WebM file lists at most its key frames (the Cues); a
transport stream lists nothing. Their index is made by reading the file
through once, front to back, 1 MiB at a time, and keeping 29 bytes a
packet. Nothing else differs for a caller that does not ask:

```js
const demuxer = await sublime.openDemuxer(file, { onIndexProgress });   // the pass, with progress
// tracks, index(), read(): as for an MP4 file
```

`openDemuxer` resolves when the pass is done. The pass is the file read
once: for an hour of 1080p (2.1 GB) the module's own work is 1.5 s for
Matroska and 3.6 s for a transport stream, and the rest is what the
`Blob` takes to read (`DOCS/benchmarks/demux.md`: 6.6 to 31 s in Chrome
on a day its `Blob` alone took 5 to 19 s). A caller that wants the file
open at once asks for that:

```js
const demuxer = await sublime.openDemuxer(file, { index: "lazy", onIndexProgress });
demuxer.indexComplete;                                   // false
const keys = await demuxer.keyTimes(video.id);           // from the Cues, nothing else read
const poster = await demuxer.readAt(video.id, keys.pts[keys.pts.length >> 1], 1);
const first = await demuxer.read(video.id, 0, 60);       // reads the file as far as packet 59
const index = await demuxer.index(video.id);             // reads the rest; indexComplete is true
```

- **`index: "lazy"`** (an option of `openDemuxer`; `"full"` is the
  default, and the MP4 family ignores it). The file's header is read
  (in a transport stream, the first packets of each stream; in
  Matroska, the tracks and the Cues where the seek head names them),
  and `tracks` say what that says. What only the whole file says is
  `null` until the pass has ended: `sampleCount`, `keyframeCount`,
  `bitrate`, `durationTicks`, `startUs`, `frameRate`, `vfr`,
  `minFrameTicks`, `maxFrameTicks`, `hasBFrames`, `closedGops`,
  `padding`. Then the same track objects are filled in and
  `indexComplete` is true.
- **`read(trackId, first, count)`** on a lazy file reads the file on as
  far as packet `first + count - 1` and no further: a player that starts
  at the beginning plays while the rest is unread.
- **`index(trackId)`** reads the rest of the file (every track's index
  comes of the one pass), calling `onIndexProgress` as it goes.
- **`await demuxer.keyTimes(trackId)`** is `{ timescale, pts,
  complete }`: when the track's key frames are shown, a `Float64Array`
  in the track's timescale, rising. With the index in hand (always, for
  the MP4 family) these are its sync samples and `complete` is true.
  Before that, a Matroska or WebM file gives what its Cues name
  (ffmpeg and mkvmerge cue every key frame of the video, and not the
  sound); a file without Cues and a transport stream give none.
- **`await demuxer.readAt(trackId, ticks, count)`** is the packets from
  the key frame shown last at or before `ticks`, in decode order: `{
  sample, pts, duration, flags, data }`. Where the Cues name key frames
  of the track and the index is not whole, the packets are read from
  the cluster the Cues point at, without the index: `sample` is `null`,
  `flags` are what the packet alone says (1, 2, 8, 16), and `duration`
  is `null` where the block states none. Otherwise it is `index` and
  `read`, with the index's numbers.

What each container states, and what is made of the rest:

| | MP4, MOV, M4A, 3GP | Matroska, WebM | MPEG-TS |
|---|---|---|---|
| The index | read from `moov` and `moof`; the media is not touched | one pass over the file (`"lazy"`: as far as asked; key times from the Cues at once) | one pass over the file |
| `timescale` | the track's own | what `TimestampScale` makes a tick: 1000 as a rule (1e9 when the scale does not divide a second), the same for every track | 90000 |
| `id` | the track id | the track number | the PID |
| `dts` | stated | **not stated: derived.** Matroska stores presentation times only. Where nothing is reordered `dts` is `pts`; else the track's presentation times in rising order, each sample given the one `reorderDepth` places before its own, so `dts <= pts` always and the first samples' are before the first `pts`. The same pictures in an MP4 file may state a larger delay | stated (the PES header's; `pts` where it gives one time), with the 33-bit wrap counted through |
| times start at | the media's own; `startTicks` is the edit list's start | the file's; `startTicks` is the track's `CodecDelay` in ticks, rounded (6.5 ms of Opus pre-skip is 7 at a millisecond a tick; `encoderDelay` is exact, in samples) | 0 at the earliest first time of the file's streams (the stream's own start is arbitrary); `startTicks` is 0, and a track that starts later says so in `startUs` |
| `duration` | stated | **stated for few blocks:** a picture lasts until the next one shown, a sound packet until the next unless that differs from what its block states or its codec counts (Opus, Vorbis, FLAC) by more than a tick; the last packet what it states, else 0. So `dts[n] + duration[n]` is not `dts[n + 1]` where pictures are reordered | sound: counted from the frames' samples, exact over time (4180, 4179, ... for 1,024 samples at 22.05 kHz). Pictures: **not stated;** the gap to the next decode time, and the last picture's the one before it |
| `frameRate`, `vfr` | from the durations | the stated `DefaultDuration` where the times keep to it within a tick (`30000/1001` from 33,366,667 ns); without one, exact only if every gap is the same number of ticks, else `null` and `vfr: true`, though the pictures may be evenly spaced | from the decode times |
| `flags` | as far as `flags` asks | read from every packet as it passes: always `flagsFrom: "all"`, whatever is asked | the same |
| `keyframeCount` | sync samples | blocks marked key | access units with an IDR picture, a recovery point or a random access picture |
| `offset` | every sample's | every sample's (a laced frame's own bytes too), or -1 for a whole track that is stripped or deflated | -1 |
| `description`, packets | as stored | as stored (`CodecPrivate`); VP9 has none (`null`), and its `codecString`, bit depth, chroma and size are read from the first key frame, with the least level its picture's size allows | **converted:** see below |
| `edits`, `rotation`, `matrix`, `creationTime`, `name` of a handler | stated | `edits` is empty; `rotation` from Projection's roll (quarter turns of a flat picture; else 0), `matrix` never; `creationTime` from DateUTC | not stated |
| `encoderDelay`, `padding` | edit list, `iTunSMPB` | `CodecDelay`, and the last block's `DiscardPadding`; else Opus's pre-skip | 0: not stated |
| `colour`, `hdr` | `colr`, `mdcv`, `clli`, else the stream | Matroska's `Colour` (the code points, MasteringMetadata, MaxCLL, MaxFALL), else the stream (its first key picture). In every container what the container states wins over the stream, field by field, and the stream fills in what it leaves out | the stream |
| cut short | the index stops at the last whole sample, with a `truncated` warning | the same | the last PES packet is taken as it is |

**A transport stream's packets are converted, not passed as stored.**
H.264 and HEVC lie in a transport stream as Annex B: start codes, and
the parameter sets inside the stream. WebCodecs takes that form when a
decoder is configured without a `description`, but an MP4 or Matroska
muxer does not, and a caller would have to tell the two apart. So a
transport stream's access units come out as every other container's do:
NAL units with four-byte lengths before them, the access unit delimiter
left out, and a `description` (`avcC`, `hvcC`) made of the first
parameter sets the stream shows. The parameter sets stay in the packets
too, so a stream that changes them part way still decodes (as `avc3`
and `hev1` streams do). Pictures before the first parameter sets are
left out: nothing can decode them. AAC in ADTS comes out as raw frames,
the header taken off, with the AudioSpecificConfig the first header
states (two bytes: object type, rate, channels) as the `description`;
MPEG audio and AC-3 as their frames. One PES packet is taken for one
access unit of video, as every broadcast and ffmpeg write them.

- **How packets are read.** Those that are runs of the file (Matroska,
  as a rule) are read by the caller's thread from the source, as an MP4
  file's are. The others are put together in the module: it goes back
  to the unit the packet begins in (the transport packet its PES packet
  starts in, the Matroska cluster), asks for the file from there 256 KiB
  at a time, and hands the packets over as the pass did, each checked
  against the index's size and time; at most 32 MiB of packets a round.
  Pictures cost little more than their own bytes (392 MB of an hour's
  transport stream read for 368 MB of them); sound read alone drags the
  pictures between its packets through the module with it.
- **Memory.** The module holds 29 bytes a packet (8 MB for an hour of
  30 pictures a second with its sound; 20 MB of module memory in all
  after the pass, 28 MB at most) and the slice of the file it is
  reading: 1 MiB during the pass, the packets asked for while they are
  put together. A Matroska file's Cues are held too (24 bytes a point).
  At most 16.7 million packets are indexed; a file with more is
  refused (`failed`).
- **What is checked.** Eleven fixtures written by ffmpeg and mkvmerge
  (`scripts/gen-demux-stream-fixtures.sh`): every packet's times, size,
  flags and bytes against ffprobe, ffmpeg's copy of the stream and its
  trace of the headers, for H.264 with B-frames and open groups, HEVC
  (10-bit HDR10), VP9, AV1, Opus, AAC, MP3 and PCM; SimpleBlocks and
  BlockGroups; EBML, Xiph and fixed-size lacing; header stripping and
  deflated frames; a live WebM without Cues or sizes; a transport stream
  whose time stamps wrap; every file cut short every 211 bytes and
  damaged at every byte of its first 1,200.

### A muxer for WebCodecs

`createMuxer` writes a real file from encoded chunks as they are made.
It takes what WebCodecs emits as it is: an encoder's output callback is
called with `(chunk, metadata)`, and both pass straight through.

```js
const file = await (await navigator.storage.getDirectory()).getFileHandle("out.mp4", { create: true });
const handle = await file.createSyncAccessHandle();      // in a worker

const mux = sublime.createMuxer("mp4", {
  video: true, audio: true,                               // the tracks that will come
  onData: (bytes, position) => handle.write(bytes, { at: position }),
});

const video = new VideoEncoder({
  output: (chunk, metadata) => mux.addVideoChunk(chunk, metadata),
  error: (error) => console.error(error),
});
video.configure({ codec: "avc1.640028", width: 1920, height: 1080, bitrate: 6_000_000,
                  avc: { format: "avc" } });               // not Annex B: see below

const audio = new AudioEncoder({
  output: (chunk, metadata) => mux.addAudioChunk(chunk, metadata),
  error: (error) => console.error(error),
});
audio.configure({ codec: "mp4a.40.2", sampleRate: 48000, numberOfChannels: 2, bitrate: 128_000 });

// ... video.encode(frame, { keyFrame }) and audio.encode(data) as the frames come ...

await video.flush();
await audio.flush();
const { size, warnings } = mux.finish();
handle.flush();
handle.close();
```

The muxer holds only the file's index: four bytes a chunk, and twelve
more wherever the track changes (with video and audio taking turns,
nearly every chunk), so a few megabytes an hour whatever the bit rate
(two hours of video at 30 frames a second with its audio, 553,504 chunks: 14 MB while muxing, and 34 MB for the moment at `finish` when the 10 MB index is written). Measured in the module: 14.7 bytes a chunk held for video with B-frames
and AAC taking turns chunk by chunk (4 of size, 12 a chunk, 8 a change
of composition offset), and the module's memory grows by 27.5 bytes a
chunk with its lists' spare room (half an hour, 138,374 chunks: 3.8 MB;
a video track given no `dts` keeps each frame's timestamp, 8 bytes, to
work out its decode times at the end).
It runs as well in a `Worker` (the example above is one), and with
`onData` `finish()` returns `bytes: null`. Chunks are passed on as they arrive and
never gathered, so memory does not grow with the media, and with the
layouts that write chunks in arrival order (`end` and `faststart`) a
chunk's bytes never enter the module at all: the module is told its size
and times, and `onData` is called with the chunk itself.

`sublime.createMuxer(format, options)`: `format` is `"mp4"`, `"mov"`,
`"m4a"`, `"webm"` or `"mkv"`. The API is the same for all five; what
differs for WebM and Matroska is said under "WebM and Matroska" below.

- `video`, `audio`: `true` for a track that will come, taken from the
  `decoderConfig` of that encoder's first output; or a decoder config
  object, to add the track at once. While a track said to come has not
  shown itself, the other's chunks are held (a second or so of them), so
  name only what will come; `finish` writes what did.
- `tracks`: an array of decoder configs, for any number of tracks;
  `addChunk(number, chunk)` then names the track by its place in it.
- `layout`: `"end"` (default) writes the media as it comes and the index
  after it: one pass, and the file is whole only at `finish`.
  `"faststart"` puts the index before the media, so the file plays
  while it downloads: with `onData` it leaves room for the index at the
  start and writes it there at `finish`; without `onData`, where the
  muxer holds the file until `finish`, it puts the index in before the
  media then, in exactly the bytes it takes, and no room is left in the
  file. `"fragmented"`
  writes a short index and then pieces, each with its own: nothing is
  ever written back, a recording cut short plays to the cut, and it is
  what Media Source Extensions take. (`faststart: true` and
  `fragmented: true` are accepted for the same.)
- `reserve` (bytes) or `expectedDuration` (seconds): the room `faststart`
  leaves in a file written through `onData` (without `onData` there is
  none to leave, and neither means anything). 4 MiB when neither is
  given, about three quarters of an hour
  of video at 30 frames a second with its audio; `expectedDuration`
  reserves 64 KiB and 3 KiB a second, enough at 60 frames a second.
  `sublime.estimateIndexBytes({ videoSamples, audioSamples, keyframes,
  chunks, reordered, variableFrameRate, descriptions, chapters, cues })` gives the most the index can
  take for a file of so many samples (4 bytes a sample, 4 a key frame,
  20 a chunk, 8 a video sample for each of `reordered` and
  `variableFrameRate`, an eighth to spare; `keyframes` and `chunks`
  default to every sample, the worst case): two hours at 30 frames a
  second with AAC at 48 kHz taking turns chunk by chunk is 15.9 MB.
  An index that outgrows the room is written at the end instead, never
  an error: `finish` returns `layout: "end"` and says so in `warnings`;
  the file is whole, but not fast-start.
  What is left of the room stays in the file as padding (a `free` box):
  a short recording written with the default is 4 MiB longer than its
  media. To have such a file without it, `remux` it into its own format,
  which also makes any file fast-start afterwards.
- `fragmentDuration` (seconds, default 2): the length of a fragmented
  file's pieces; each starts at a video key frame, so encode one at least
  that often.
- `tags`: `{ title: "...", artist: "..." }`.
- `chapters`: `[{ atUs, title }]`, each time in microseconds from the
  start of the file. MP4, M4A and MOV get both forms players read: the
  `chpl` list (its first 255) and QuickTime's text track, which the other
  tracks refer to; a fragmented file has the list alone, and `finish`
  says so. Matroska and WebM get Chapters.
- `subtitles`: `[{ language, name, default, forced, codec, cues }]`, a
  subtitle track each: see "Subtitle tracks".
- `cover`: `{ bytes }`, a JPEG or a PNG of up to 32 MiB: `covr` in MP4
  and M4A, an attachment in Matroska. MOV and WebM have no place for
  one: `finish` says it was left out.
- `onData(bytes, position)`: called with each piece of the file and the
  position it belongs at. Positions only go up until `finish`, which
  goes back over the start exactly once: to write the media's length
  (`end`), or the index into its room with the padding after it and the
  media's length, in one piece (`faststart`; its size is the room and
  16 bytes; with an index too large for it, the media's length alone,
  and the index goes on at the end). So the
  sink must take a position: an OPFS sync access handle
  (`write(bytes, { at })`), a `FileSystemWritableFileStream`
  (`write({ type: "write", position, data })`), or a buffer.
  `fragmented` never goes back, and suits an upload or a `SourceBuffer`.
  **It may return a promise**: the next piece is not made or handed over
  until it settles, in every layout, for copied ranges and for what
  `finish` writes back, so a sink slower than the muxer is never more
  than one piece behind. From the first promise on, the calls that write
  return promises on the plain loader too: `await` each `addChunk`,
  `addVideoChunk`, `addAudioChunk`, `setPadding` and `finish`
  (`copySamples` is always awaited). Calls that are not awaited still run
  in order, but their chunks wait in memory. An encoder's output callback
  cannot wait: hold its encoder back by `encodeQueueSize` and by the
  promise of the last chunk added. A rejected promise fails the muxer:
  the call it belongs to, every later one and `finish` reject with that
  very error, and nothing more is written.
  The bytes are yours (a chunk's are a copy made for the call). Without
  `onData` the file is gathered in memory and `finish()` returns it as
  `bytes`: in one resizable `ArrayBuffer` that grows in place, so the
  file is held once, finishing it (the index put in before the media)
  included, and handed over with `transferToFixedLength` (a `Blob` can
  take it). An hour at 4.8 Mb/s peaks at the file's size where it peaked
  at twice it; with `onData` the page holds only the chunk being added.
  An engine without resizable buffers gathers the pieces and joins them
  at the end, as before.

An option none of these calls knows is refused by name (`createMuxer has
no option "fastStart"`), in `createMuxer`, `addTrack`, `addDescription`,
`copySamples` and `addChunk`'s `meta`; so is a `sampleEntry` that is not
one of the codec's. One whose value is `undefined` counts as not given.
Decoder configs are WebCodecs' own and are not checked, and `addChunk`
takes the metadata an encoder hands over (`decoderConfig`, `svc`,
`alphaSideData`) and passes over it.

The muxer:

- `addVideoChunk(chunk, metadata)`, `addAudioChunk(chunk, metadata)`: an
  encoder's output callback, as it is.
- `addTrack(config, { timescale, language, name, rotation, encoderDelay,
  padding, colorSpace, hdr, pixelAspect, sampleEntry })`: a track from a decoder
  config;
  returns its number. Before the first chunk. `encoderDelay` and
  `padding` (samples of a channel, or a video track's ticks) are what
  the encoder put before the first sample and after the last: the
  track's edit list starts after the one and ends before the other, to
  the sample (a file with sound counts its edits in the sound's rate; a
  fragmented file, whose edit list is written first, has the last
  samples of its last piece last that much less, and `finish` warns of
  what lies in a piece before it), so
  sound starts with picture (an AAC track also gets a `roll` sample
  group of -1, as ffmpeg writes, whatever is given). `encoderDelay` is
  for audio: a video encoder primes nothing (its first chunk is shown at
  its timestamp), so on a video track it is ignored, and `finish` says
  so in `warnings`; an edit skipping it would only hide the first frame.
  `colorSpace` (the
  config's own when not given: WebCodecs' names, `bt709`, `bt470bg`,
  `smpte170m`, `bt2020`, `smpte432`; `bt709`, `smpte170m`, `linear`,
  `iec61966-2-1`, `pq`, `hlg`; `rgb`, `bt709`, `bt470bg`, `smpte170m`,
  `bt2020-ncl`; or H.273 numbers) is written as a `colr` box, `nclx` with
  `fullRange` in MP4, `nclc` in MOV; `pixelAspect` (`{ num, den }`, or from
  the config's `displayAspectWidth` and `displayAspectHeight`) as `pasp`
  when it is not square. In WebM and Matroska the same goes into the
  track's Colour element; what is null or left out is not stated, but
  for `fullRange`, which is then limited (in every format, when anything
  else is given). `hdr` (`{ masteringDisplay, maxCll, maxFall }`, as a
  demuxer's track has it) is written as `mdcv` and `clli` (`SmDm` and
  `CoLL` for VP8 and VP9), or in Colour. Give `colorSpace` whenever you
  know it: Firefox's VP9 encoder leaves the stream's colour unknown and
  VP8 has no field for BT.709, and a player then guesses. Every video track gets a `btrt` (its largest
  sample, its highest bit rate over a second, its mean).
- `addDescription(track, config, { colorSpace, hdr, pixelAspect })` and
  `copySamples(track, demuxer, sourceTrackId, first, count, { atTicks, dtsAtTicks })`:
  see "Samples copied beside encoded ones".
- `addChunk(track, chunk, meta)`: `chunk` is an `EncodedVideoChunk` or
  `EncodedAudioChunk`, or its bytes (a typed array or `ArrayBuffer`) with
  `meta` `{ timestamp, duration, type }` in the chunk's own terms:
  microseconds, and `"key"` or `"delta"` (`key: true` is taken too).
  `meta.dts` is the decode time in microseconds, for reordered frames
  (optional: see B-frames).
- `addSubtitleTrack(options)` and `addCues(track, cues)`: see "Subtitle
  tracks".
- `finish()`: writes what is left and returns `{ size, warnings, bytes,
  blob, layout }` (`bytes` null with `onData`; `blob` the file instead of
  `bytes` when samples of a `Blob` were copied into it; `layout` where the index went:
  `"faststart"`, `"end"` or `"fragmented"`). `close()` drops the muxer
  instead.
- `setPadding(track, padding)`: the padding of `addTrack`, given later:
  any time before `finish` (a streaming encoder knows it at its end).
- `size`: the bytes written so far.

#### Subtitle tracks

```js
const mux = sublime.createMuxer("mp4", {
  video: true, audio: true, faststart: true,
  subtitles: [{
    language: "en", name: "English", default: true,
    cues: [
      { startUs: 500_000, endUs: 2_000_000, text: "Hello.\nTwo lines." },
      { startUs: 2_500_000, endUs: 4_000_000, markup: "<i>slanted</i>" },
    ],
  }],
});
// or, once the muxer is made and before the first chunk:
const french = mux.addSubtitleTrack({ language: "fr", name: "Français" });
mux.addCues(french, cues); // any time before finish()
```

In every format but M4A and every layout. MP4 and MOV get timed text
(`tx3g`), Matroska SubRip, WebM WebVTT; `codec: "webvtt"` asks for WebVTT
in Matroska or MP4 (`wvtt`, which few players show). Times are the chunks'
clock, in microseconds, kept to the millisecond. `text` is plain, so a `<`
is a `<`; `markup` is WebVTT cue text, of which bold, italic, underline and
colour go into every file. `id` and `settings` (`"line:0 align:start"`) are
kept where the file holds WebVTT. `language` is a code or a tag (`"en"`,
`"pt-BR"`), `default` a track shown unasked, `forced` one shown with
subtitles off.

Cues may leave gaps and overlap; timed text joins those shown at once.
Those of one `addCues` come in any order, but none starts before the last
of the call before (an error). Give them ahead of the chunks of their time,
all at the start when they are known: they are written among the chunks,
and the calls themselves write nothing. A cue that comes after its time has
been written still goes in, further on in the file. `finish`'s `warnings`
say what of the cues the file does not hold. A cue past the end of the
picture and the sound makes the file that long. In MP4 and MOV the file
starts with its picture or its sound: a cue that starts before loses what
is ahead of them, and one that is over by then is left out (`warnings` says
so).

A source's subtitles go along with `copySamples`: `mux.addCues(track,
(await demuxer.cues(id)).map(...))`, moved to where the stretch lands.

**No browser shows them.** Chrome 158 and Firefox 162 play these files and
pass over their subtitles, whatever the container: `video.textTracks` stays
empty. On a page, put the cues beside the video, as a `.vtt` in a
`<track>`; a file meant to show its captions in any browser or feed has
them burned into its pictures. `DOCS/formats/subtitles.md` has the players
that were tried.

#### Samples copied beside encoded ones

A cut in the middle of a group of pictures needs new pictures only until
the next key frame. `copySamples` puts a source's samples into the file
as they are, between chunks an encoder made: nothing is decoded, and from
a `File` the bytes are not even read.

```js
const demuxer = await sublime.openDemuxer(file);
const source = demuxer.tracks.find((track) => track.kind === "video");
const index = await demuxer.index(source.id);

const own = sublime.parseVideoConfig(source.codecString, source.description);
const mux = sublime.createMuxer("mp4", {
  onData: (data, position) => data instanceof Uint8Array ? write(data, position) : writeSlice(data.blob, data.start, data.end, position),
});
let video;                                     // made from the encoder's first output
const encoded = (chunk, metadata) => {        // a VideoEncoder's output callback
  if (metadata.decoderConfig) {
    const { same, differences } = sublime.compatible(own, sublime.parseVideoConfig(metadata.decoderConfig.codec, metadata.decoderConfig.description));
    if (!same) throw new Error(differences.join("; "));     // encode the whole file instead
    video ??= mux.addTrack(metadata.decoderConfig, { timescale: source.timescale, sampleEntry: "avc3" });
  }
  mux.addChunk(video, chunk);
};
// ... the pictures from the cut to the first key frame `from` (a sample flagged 1), flushed ...
const { endTicks } = await mux.copySamples(video, demuxer, source.id, from, count, { atTicks });
// ... the pictures from endTicks on, encoded from a key frame ...
```

- **`await copySamples(track, demuxer, sourceTrackId, first, count,
  { atTicks, dtsAtTicks })`** copies samples `first` to
  `first + count - 1` (decode order). `atTicks` is the first one's
  **presentation** time, when it is shown, in the track's ticks; the
  others are shown as far after it as in the source. Resolves to
  `{ endTicks, dtsEndTicks, bytes }`: where the last frame shown ends (the
  next run's `atTicks`), where the last one decoded does (`null` without
  decode times), and the bytes copied.
  A video run starts at a sample flagged 1; end it where a group ends (at
  the next sample flagged 1 or 2). It throws, and the muxer goes on, for a
  start in an open group, a time the track has a frame at already, another
  codec, or sound that is set up differently. Await it before the track's
  next chunk and before `finish`; copy a second or two at a time and let
  the sound take turns. Sound is copied the same way: take the packet
  before the cut too, and give `encoderDelay` the samples to skip.
- **The colour of copied samples.** One description speaks for a whole
  WebM or Matroska track (and for any track with its sets in band, or of
  VP8, VP9 or AV1): give `addTrack` the source's, `{ colorSpace:
  source.colour, hdr: source.hdr }`. Where the samples copied are of
  another colour than the track states, or are VP8 or VP9 and it states
  none, `finish` says so in `warnings`.
- **Decode times, one of two ways a track.** Left out everywhere (no
  `dtsAtTicks`, no `meta.dts` on the track's chunks), they are worked out
  over the whole track, across the joins, with one delay. Or give them
  everywhere: `dtsAtTicks` is the first sample's **decode** time, the
  others are decoded as far after it as in the source, and every other
  chunk of the track comes with `meta.dts`. So the caller sets one
  reorder delay for all the parts: `dtsAtTicks = atTicks - delay`, the
  delay being the largest any part needs. It may be below zero. A copy
  that would decode a sample after it is shown is refused, with the time
  that would do; so is one decoded before the track's last sample, and
  `dtsAtTicks` in a track whose chunks came without `dts`. Copied into a
  track whose chunks have `dts`, a run without `dtsAtTicks` keeps the
  source's own delay. Matroska and WebM store no decode times.
- **Rounding.** Give `addTrack` the source's `timescale` and nothing is
  rounded. Otherwise each time is the source's distance from the run's
  first sample, multiplied out exactly and rounded once to the nearest
  tick: never more than half a tick off, however long the run (nothing is
  added up), and decode times never go back (two may meet when the
  track's ticks are longer than a frame). `endTicks` is rounded the same
  way, so placing many runs end to end by it can add half a tick a join:
  over many joins, work `atTicks` out from the source's times instead.
- **Any container `openDemuxer` reads** can be the source: Matroska, WebM
  and MPEG-TS too. Samples that are no run of the file (a transport
  stream's, a Matroska track's stored stripped or deflated) are read
  through the module and handed on as bytes; a transport stream's are
  length-prefixed already. A Matroska file's times are whole milliseconds
  as a rule, and stay so.
- **Where the bytes go.** `onData` is given `{ blob, start, end, position }`
  for a stretch of the source, and `position` again as its second
  argument. Without `onData`, `finish` returns the file as `blob`, made of
  slices of the source. A fragmented, WebM or Matroska file, and a source
  that is not a `Blob`, have the bytes read, 8 MiB at a time. An hour of
  30 frames a second (108,000 samples) is copied in 0.2 to 1.4 s.
- **Two encoders' parameter sets in one track.** With `sampleEntry:
  "avc3"` (H.264) or `"hev1"` (HEVC) every key frame, copied or encoded,
  is written with its own stream's parameter sets before it. Without it
  the file has a sample description for each stream (`avc1`, `hvc1`),
  which is as valid and **which browsers do not play**: Chrome 158 and
  Firefox 162 stop with a decoding error at the first change, and ffmpeg
  decodes such a file from its start but not after a seek. `finish` warns
  of it. An `avc3` file, and one with the single `avc1` description of
  `joinDescriptions` (below), played and sought correctly in desktop
  Chrome and Firefox; Safari, QuickTime, phones and hardware decoders are
  untested. `DOCS/formats/mp4.md` ("Two streams
  in one track") has what was tried.
- **`sublime.joinDescriptions(source, encoder)`** (H.264) makes one plain
  `avc1` description of both streams' parameter sets: the source's as
  they are, the encoder's under ids the source does not use. Each is a
  `description` or a decoder config. It returns `{ codec, description,
  ppsIds, lengthSize, encoderLengthSize }`. Every access unit of the
  encoder then goes through **`sublime.bitstream.renumberPps(accessUnit,
  ppsIds, { lengthSize, to })`**, which has its slices name their picture
  parameter set by the new id and leaves out the parameter sets and
  buffering period messages in it (`lengthSize`: the encoder's
  `encoderLengthSize`, 4 when not given; `to`: the description's
  `lengthSize`, the same when not given). Copied samples stay as they
  are, and `copySamples` finds the source's sets in the track's
  description by itself:

  ```js
  const join = sublime.joinDescriptions(source.description, metadata.decoderConfig);
  video = mux.addTrack({ ...metadata.decoderConfig, codec: join.codec, description: join.description }, { timescale: source.timescale });
  // each of the encoder's chunks, its bytes in `data`:
  mux.addChunk(video, sublime.bitstream.renumberPps(data, join.ppsIds, { lengthSize: join.encoderLengthSize, to: join.lengthSize }), { timestamp, duration, type });
  ```

  A new id's code in the slice header is as long as the old one's, or
  whole bytes longer or shorter, so the slice's data is copied as it is.
  Refused by name: HEVC, profiles neither of which holds the other,
  another chroma format or bit depth, more than 31 sequence parameter
  sets, and an id with no such free one below 57 (0 has 16 to go to; 3 to
  6 only one another). To join a third stream, join it to the
  description made of the first two. `DOCS/formats/mp4.md` ("Two streams
  in one track") has how each of the three ways plays.
- **`addDescription(track, config)`** gives a track another encoder's
  config for `addChunk(track, chunk, { description })`; it returns the
  index (0 is the track's own; one the track has already, or whose
  parameter sets are all in one it has, is found again).
  `copySamples` does it by itself.
- **`sublime.parseVideoConfig(codec, description)`** reads a decoder
  config: `{ codec, codecString, profile, level, bitDepth, chromaBitDepth,
  chroma, width, height, pixelAspect, colour, interlaced, refFrames,
  reorderFrames, entropy, pocType, spsId, ppsId, lengthSize }`, `null` for
  what is not stated. **`sublime.compatible(a, b)`** compares two:
  `{ same, differences, notes }`, in words (`"size: 1920x1080 and
  1280x720"`). `same` needs the codec, profile, bit depth, chroma, size,
  pixel aspect, colour and scan to agree; `notes` has what each stream's
  own parameter sets take care of (level, reference frames, entropy coder).
- **`sublime.videoDescription(codec, keyFrame)`** makes the `description`
  an encoder did not give (Annex B H.264 and HEVC, AV1) from its first key
  frame. With the threaded loader this and `parseVideoConfig` are promises.
- **`sublime.bitstream`** has plain functions on H.264 and HEVC access
  units, each returning new bytes: `annexBToLengthPrefixed(unit)`,
  `lengthPrefixedToAnnexB(unit, { lengthSize })`,
  `insertParameterSets(codec, unit, description)` (after the delimiter,
  if there is one), `parameterSets(codec, description)`, `renumberPps(unit,
  ppsIds, { lengthSize, to })` (above), and `stripUnits(codec, unit,
  { sei, aud, parameterSets, lengthSize })`.

#### WebM and Matroska

`createMuxer("webm", ...)` and `createMuxer("mkv", ...)` write the file
as clusters, each chunk behind a few bytes of header, so the chunks'
bytes do go through the module (as with `fragmented`); what it holds is
one cluster (up to 5 MiB or 5 seconds, ended at each video key frame)
and a queue of at most two seconds or 8 MiB a track that puts the
chunks in order of time, whatever the length of the recording.

```js
const writable = await handle.createWritable();        // File System Access; any sink that takes a position
const mux = sublime.createMuxer("webm", {
  video: true, audio: true,
  onData: (bytes, position) => writable.write({ type: "write", position, data: bytes }),
});

const video = new VideoEncoder({
  output: (chunk, metadata) => mux.addVideoChunk(chunk, metadata),
  error: console.error,
});
video.configure({ codec: "vp09.00.10.08", width: 1280, height: 720, bitrate: 2_000_000 });

const audio = new AudioEncoder({
  output: (chunk, metadata) => mux.addAudioChunk(chunk, metadata),
  error: console.error,
});
audio.configure({ codec: "opus", sampleRate: 48000, numberOfChannels: 2, bitrate: 128_000 });

// ... video.encode(frame, { keyFrame }), audio.encode(data) ...

await Promise.all([video.flush(), audio.flush()]);
const { size } = mux.finish();
await writable.close();
```

- **Codecs.** WebM holds `vp8`, `vp09.*`, `av01.*`, `opus` and `vorbis`;
  a track of anything else is refused when it is added ("WebM does not
  hold it"). Matroska also takes `avc1.*`, `hvc1.*`, `mp4a.*`, `flac`
  and `mp3`. The `description` is stored as the track's CodecPrivate:
  `avcC`, `hvcC`, `av1C` (made from the first key chunk when the encoder
  gives none; chunks wait in the module until that key frame comes, 32
  MiB at most), `OpusHead` (one with no pre-skip is made when there is
  none), the Xiph-laced Vorbis headers, `fLaC` with its stream
  description, an AudioSpecificConfig. A VP9 track's profile, level and
  bit depth are written from its codec string.
- **Layout.** There is one: leave `layout`, `faststart`, `fragmented`,
  `reserve` and `fragmentDuration` out (any but `end` is refused).
  `rotation` is not written in these files.
- **`onData` and `finish`.** Pieces come in order: the header, a
  cluster at a time, then the seek index (Cues). `finish` then calls
  `onData` three more times with positions near the file's start: the
  segment's size, where the Cues are, the duration. A sink that cannot
  go back (a network upload) may ignore calls whose position is below
  what it has written: the file is then what a live recording is,
  playable from the start, with no duration shown and slower seeking,
  and `convert(file, "webm", "webm")` repairs it later.
- **Times.** Chunks are written at their `timestamp`, rounded to the
  millisecond WebM counts in; `meta.dts` is not used (Matroska stores
  when a frame is shown, in the order the frames are decoded: add them
  in that order). An Opus track is given a CodecDelay from its
  `OpusHead` (or from `encoderDelay`, which is then written as the
  `OpusHead`'s pre-skip) and a SeekPreRoll of 80 ms, so players drop the
  pre-skip and sound stays in step with picture. AAC's `encoderDelay` (and
  any other sound's) is written as the CodecDelay too, and `padding` as
  the last block's DiscardPadding; chunks that are nothing but padding
  are left out. **Firefox 162 passes over both for AAC**: its sound starts
  late by the delay (21 ms for 1,024 samples at 48 kHz), as it does
  without them, while ffmpeg cuts the delay to the sample and Chrome 158
  within one of them; `finish` warns of it. MP4 is in step in all three.
  Leaving the delay's chunks out instead would spoil the first 21 ms,
  which are decoded with them. Padding given when the other tracks have
  gone on for more than two seconds after the sound's last chunks comes
  too late to be written: `finish` says so. `colorSpace` and
  `hdr` are the track's Colour element; `pixelAspect` is not written in
  these files.
- **Seeking and duration** come at `finish`, written back through
  `onData` at their places (the three calls above): no room is reserved
  at the front. A file whose sink went no further back plays from the
  start, as a live recording does.
- A file made this way converts on like any other:
  `sublime.convert(bytes, "webm", "mp4")`.

What each config becomes in MP4, MOV and M4A:

| `codec` | Needs | Written as |
|---|---|---|
| `avc1.*`, `avc3.*` | `description` (the `avcC` record): configure the encoder with `avc: { format: "avc" }` | `avc1` with `avcC`; `avc3.*` as `avc3`, its parameter sets before every key frame too (`sampleEntry: "avc1"` for `avc1`) |
| `hvc1.*`, `hev1.*` | `description` (`hvcC`): `hevc: { format: "hevc" }` | `hvc1` with `hvcC` |
| `av01.*` | nothing: the record is read from the first key chunk when there is no `description` | `av01` with `av1C` |
| `vp09.*` | nothing: the record is made from the codec string | `vp09` with `vpcC` |
| `vp8` | nothing | `vp08` with `vpcC` |
| `mp4a.40.*` | `description` (the AudioSpecificConfig) when the encoder gives one; AAC-LC's is made from the rate and channels otherwise. Raw AAC, not ADTS: `aac: { format: "aac" }` | `mp4a` with `esds` |
| `opus` | `description` (OpusHead) when given | `Opus` with `dOps` |
| `flac` | `description` (`fLaC` and the stream info) | `fLaC` with `dfLa` |
| `mp3`, `mp4a.6b` | nothing | `mp4a` with `esds` |

Video also needs `codedWidth` and `codedHeight`, audio `sampleRate` and
`numberOfChannels`; all are in the config an encoder emits. Anything
else is refused with a message naming it, when the track is added.

Things to know:

- **Order.** MP4, MOV and M4A: chunks are written in the order they are
  given, never reordered by time; a run of adds to one track is one
  chunk of the file (up to 1 MiB, then another), so a caller that
  interleaves in runs of about half a second gets chunks of half a
  second. Two encoders running side by side interleave well enough; a
  muxer fed all of one track and then all of the other writes a file
  that plays but seeks badly over a network. Nothing is held for a run,
  however long (with `onData`, only its index). WebM and Matroska put
  the chunks in order of time, through a queue of at most two seconds or
  8 MiB a track. `fragmented` holds a piece until the next video key
  frame after `fragmentDuration`, or 32 MiB. Chunks that come while a
  track said to come (`video: true`) has not shown itself are held up
  to 64 MiB; past that the call throws, naming the track.
- **Timestamps** are the chunks' own (microseconds), when each is shown,
  and may start anywhere: the track shown first starts at zero, and a
  track whose first chunk is shown later starts with an empty edit of
  that delay (not a gap in its samples). Video is counted in 90,000
  ticks a second and audio in its sample rate (`timescale` on `addTrack`
  overrides: `{ timescale: 30000 }` for 29.97 frames a second gives each
  frame exactly 1001 ticks from microsecond timestamps). A sample lasts
  until the next one's decode time; a chunk's `duration` may be missing,
  and counts only for a track's last chunk.
- **Large files.** Past 4 GiB the chunk offsets are 64-bit (`co64`; the
  `mdat` box always has a 64-bit length), and a track or edit past
  2^32 ticks gets version 1 headers (`mdhd`, `tkhd`, `mvhd`, `elst`).
- **B-frames.** A chunk carries when it is shown, not when it is
  decoded, and an encoder that reorders frames (Firefox's H.264 encoder
  does) hands them out in decoding order with timestamps that go back.
  Without `meta.dts` a video track's decode times are worked out as
  ffmpeg does: the timestamps sorted, moved back by the least delay that
  decodes no frame after it is shown, so the first decode time is below
  the first timestamp. With `meta.dts` (which may be below zero) those
  are used, and must not go back. Either way every frame is kept, its
  `ctts` offset is positive (version 1 only for a `dts` given after its
  timestamp), and the track's edit list starts its media at the
  earliest shown frame (`media_time` = the delay, as ffmpeg writes it):
  the picture starts at its first timestamp, in step with the sound and
  its own edit for the encoder's delay. A fragmented file says the same
  with each piece's `tfdt` and `trun` offsets. Another track's chunks
  without `dts` are decoded when they are shown and come in that order.
  WebM and Matroska time each block by its timestamp in the order the
  chunks came (`dts` is not used).
- **Errors.** A chunk that is refused (an unknown track, time going
  back) throws, and the muxer stays failed: every later call throws the
  same. Nothing more is written.
- **The threaded loader.** `SublimeThreads` has the same `createMuxer`,
  `remux` and `probe`. `addChunk`, `addVideoChunk`, `addAudioChunk` and
  `finish` return promises there (the module is in a worker); chunks are
  taken in the order of the calls whether or not each is awaited, and a
  failure rejects the call that met it, every later one, and `finish`.
  `onData` is called on the page's thread. None of this uses threads:
  the plain loader does it as fast.

Both `sublime.js` and `sublime-threads.js` import `sublime-media.js`,
which holds the muxer and the copy; ship it beside them.

### AAC packets for the muxer: `createAudioEncoder`

`encodeAudio(..., "aac")` writes a whole stream at once. For a mix that
is rendered a piece at a time and muxed as it goes, the same encoder
takes samples in pieces and hands out raw AAC packets as each is made:

```js
const encoder = await sublime.createAudioEncoder("aac", { sampleRate: 48000, channels: 2, quality: 80 });
const track = mux.addTrack(encoder.config, { encoderDelay: encoder.encoderDelay });
let at = 0;                                                // packets so far
const add = (packets) => {
  for (const packet of packets) {
    mux.addChunk(track, packet, { timestamp: Math.round(at * 1024 / 48000 * 1e6), key: true });
    at += 1;
  }
};
for (const block of renderedBlocks) {                       // [left, right] Float32Arrays
  add(await encoder.encode(block));
}
const { packets, padding } = await encoder.finish();
add(packets);
mux.setPadding(track, padding);                             // known only now
```

- `createAudioEncoder("aac", { sampleRate, channels, quality, bitrate,
  effort })`: AAC-LC at 8 to 96 kHz in the standard's steps, 1, 2, 3, 5
  or 6 channels; `quality` 1 to 100 (80 when neither is given) for a
  variable rate, `bitrate` (kilobits a second) for a constant one,
  `effort` `"fast"`, `"balanced"` or `"max"`: `encodeAudio`'s options.
  A promise with the threaded loader (the encoder runs on its worker;
  `encode` and `finish` return promises there, taken in order); the
  encoder itself on the plain one. Comes with the audio or the media
  family: `sublime-media*.wasm` has it, with the same packets, so a page
  exporting video needs no second module for its sound (ship
  `sublime-decode.js` beside it, where the encoder's JavaScript is).
- `config`: the `AudioDecoderConfig`: `codec` `"mp4a.40.2"`,
  `sampleRate`, `numberOfChannels`, `description` (the
  AudioSpecificConfig, two bytes). As `addTrack` takes it, or
  `AudioDecoder.configure`.
- `encoderDelay`: **1024**, the samples of a channel the stream starts
  with that are the encoder's (a frame of silence), as in every
  `encodeAudio` AAC stream (an `.aac` file decodes to them first; an
  `.m4a` cuts them with its edit list). `frameSize`: 1024 samples a
  packet.
- `encode(planes)`: an array of `Float32Array`s, a channel each, as long
  as each other (full scale at 1), or an `AudioData`. Returns the whole
  packets made so far (`Uint8Array`s; none until 2048 samples are in,
  then one for each 1024). Any length of piece; the module is handed 64
  Ki frames at a time and holds at most three frames of samples.
- `finish()`: `{ packets, padding }`: the last packets, and the samples
  of a channel of silence after the last sample (0 to 1023) that end
  the last packet. `close()` drops the encoder instead.
- The packets are those of `encodeAudio(samples, spec, "aac", options)`
  for the same samples, without their ADTS headers, however the samples
  are cut (the tests hold them to it).

## The fast module

The zip holds two builds of the same converter. `sublime.wasm` is built
for size (5.9 MB, 2.6 MB gzipped) and runs wherever WebAssembly does.
`sublime-fast.wasm` is built for speed, with 128-bit SIMD (9.8 MB, 3.7 MB
gzipped): it takes half to two thirds of the time on images (a quarter
for lossless WebP, about half for HEIC encoding) and as little as a third
on large workbooks and documents, and writes the same bytes. In Firefox
it is level with the browser's own canvas encoders on PNG to JPEG and
JPEG to PNG at the default effort and 14% ahead from WebP to JPEG; with
`effort: "fast"` it writes a PNG from a JPEG in under half of canvas's
time and from a WebP in three quarters, and from a canvas's pixels
(`encodeRGBA`) the two are level, the module's PNG 14% smaller. Canvas's
JPEG encoder is 2.5 times faster than the module's from pixels
(`DOCS/benchmarks/wasm.md`). It needs Chrome or Edge 91, Firefox 89, Safari 16.4, or
node 16.4; an older engine refuses to compile it, so fall back:

```js
import { Sublime } from "./sublime.js";
let sublime;
try {
  sublime = await Sublime.load(new URL("./sublime-fast.wasm", import.meta.url));
} catch {
  sublime = await Sublime.load(new URL("./sublime.wasm", import.meta.url));
}
```

To skip the wasted download on an engine without SIMD, test first:

```js
const simd = WebAssembly.validate(new Uint8Array([
  0, 97, 115, 109, 1, 0, 0, 0, 1, 5, 1, 96, 0, 1, 123, 3, 2, 1, 0,
  10, 10, 1, 8, 0, 65, 0, 253, 15, 253, 98, 11,
]));
const sublime = await Sublime.load(simd ? "./sublime-fast.wasm" : "./sublime.wasm");
```

A page that converts documents only and counts every byte can ship the
small module alone. Fonts added with `addFont` belong to one instance:
add them to whichever module you loaded. Neither module has threads: a
12-megapixel photograph takes about 20 seconds into HEIC with the fast
module (16 with `effort: "fast"`), 45 with the small one, and under 2 on
the command line. Run conversions in a Worker. `DOCS/benchmarks/wasm.md`
has the measurements.

## Bundles

A page that converts one kind of file can load a module with only those
formats. The zip holds ten bundles beside the full modules, each small
and fast like them, and threaded where threads pay (the image and audio
writers run on threads; the data and document converters barely do) and
for media, so that a page on the threaded loader has one (a stream copy
starts no thread; that build is the fast one for that loader).
A bundle's files are `sublime-<bundle>.wasm`, `sublime-<bundle>-fast.wasm`
and `sublime-<bundle>-threads.wasm`:

| Bundle | Families (formats) | Small: bytes, gzip, brotli | Fast | Threaded |
|---|---|---|---|---|
| `sublime` | every one | 5,886,208, 2,635,388, 2,123,697 | 9,830,215, 3,743,477, 2,841,059 | 9,093,803, 3,684,573, 2,823,152 |
| `sublime-images` | images: PNG, JPEG, WebP, BMP, TGA, QOI, Netpbm, ICO and CUR, TIFF, and a GIF's first frame | 684,903, 288,036, 239,742 | 1,028,968, 382,310, 303,725 | 1,028,606, 400,358, 319,605 |
| `sublime-images-heic` | images and heic: the same and HEIC | 963,236, 399,950, 329,061 | 1,513,036, 552,147, 433,065 | 1,579,169, 603,026, 471,940 |
| `sublime-images-svg` | images and svg: the raster formats, SVG drawn into them, and pictures traced into SVG | 1,263,785, 539,311, 441,315 | 1,977,384, 743,566, 580,049 | 1,889,039, 748,874, 589,617 |
| `sublime-images-animation` | images and animation: the same, and GIF, APNG and WebP with every frame, read and written (`openAnimation`, `createAnimationEncoder`) | 799,227, 336,603, 278,362 | 1,227,340, 456,761, 358,737 | 1,208,260, 472,057, 372,956 |
| `sublime-pdf` | pdf-render, pdf and images: PDF pages drawn into the raster formats and, with `openPdf`, for a viewer; images set as PDFs | 1,553,304, 769,500, 653,663 | 2,311,476, 983,448, 796,871 | 2,199,276, 987,664, 807,701 |
| `sublime-audio` | audio, media and wma: WAV, AIFF, FLAC, MP3, AAC (read and written, ADTS and M4A), WMA (read), and the containers MP4, MOV, M4A, 3GP, Matroska, WebM, Ogg, Opus, MPEG-TS, and subtitle files | 1,713,299, 760,349, 618,428 | 2,998,375, 1,104,635, 842,094 | 2,836,521, 1,106,356, 848,494 |
| `sublime-media` | media: the containers MP4, MOV, M4A, 3GP, Matroska, WebM, Ogg, Opus, MPEG-TS, subtitle files (SubRip, WebVTT, SubStation Alpha read), and FLAC files as streams (of the audio codecs, only `createAudioEncoder`'s AAC encoder) | 916,086, 402,367, 329,932 | 1,608,402, 594,018, 452,637 | 1,489,199, 590,526, 453,459 |
| `sublime-data` | data and spreadsheets: CSV, TSV, JSON, JSON Lines, YAML, TOML, XML, INI, MessagePack, CBOR, property lists, Excel, OpenDocument spreadsheet | 671,865, 278,230, 229,854 | 1,082,028, 393,704, 306,169 | none |
| `sublime-data-extra` | data-extra, data and spreadsheets: the same, and SQLite (read), NumPy, vCard, iCalendar | 844,848, 349,771, 287,510 | 1,370,320, 494,873, 382,111 | none |
| `sublime-documents` | documents, pdf and iwork: Markdown, HTML, text, Word, OpenDocument text, RTF, EPUB, PDF, Pages, Numbers | 2,685,673, 1,171,248, 950,072 | 4,222,142, 1,602,736, 1,231,641 | none |

A bundle converts between its own formats exactly as the full module
does, byte for byte, and loads the same way:

```js
const sublime = await Sublime.load(new URL("./sublime-images.wasm", import.meta.url));
```

A threaded bundle loads with `sublime-threads.js` as the full threaded
module does (see The threaded module), and where threads cannot run it
falls back to the same bundle, not to the full module:
`sublime-images-heic-threads.wasm` to `sublime-images-heic-fast.wasm`,
then `sublime-images-heic.wasm`, beside it. `fallbackNames(fileName)`,
exported by the loader, gives that list; `options.fallback` replaces it:

```js
import { SublimeThreads } from "./sublime-threads.js";
const sublime = await SublimeThreads.load(new URL("./sublime-images-heic-threads.wasm", import.meta.url));
// or name the fallback yourself:
//   SublimeThreads.load(url, { fallback: [new URL("./sublime-images-heic.wasm", import.meta.url)] })
```

What it leaves out it says so of. `formats()` and `paths()` list only
what the bundle converts (so `formatFor("photo.heic")` is `null` in
`sublime-images.wasm`), and `convert` with a format it leaves out comes
back `unknown-format` with a message naming the bundle's families:
`'heic' (HEIC image) is not in this build: it comes with the heic family,
and this build has the images family`. `encodeRGBA` and `encodeRGB` in a
bundle without images (`audio`, `media`, `data`, `data-extra`) come back the same way for any
image format. In `sublime-documents.wasm` a PDF is read for its
text and written, and its pages are not drawn: `openPdf` throws "PDF pages
are not drawn in this build". A bundle with neither PDF nor SVG (`images`, `images-heic`, `audio`,
`media`, `data`, `data-extra`) has no fonts to take: `addFont` throws "fonts are for writing
PDF and drawing SVG, which are not in this build" and `uncovered(text)` finds nothing.
The video and audio containers are the `media` family, which
`sublime-audio.wasm` is built with beside `audio`: it, its fast and its
threaded build have `remux`, `probe` and `createMuxer` as the full
modules do, and the loaders import `sublime-media.js` for them, so it
ships beside them. `sublime-media.wasm` is `media` alone, for a page
that works on video: it changes a file's container, takes its sound out,
mutes it, strips its tags, turns it and cuts it (`convert` and `remux`),
describes it (`probe`) and writes WebCodecs output (`createMuxer`), all
by copying streams. It encodes AAC a piece at a time for that muxer
(`createAudioEncoder("aac", ...)`, the full module's packets), and that is
its one audio codec: nothing is decoded, `convert`, `remux` and
`encodeAudio` encode nothing, a FLAC file's frames are
copied into and out of Ogg, Matroska and MP4, and `wav`, `aiff` and
`mp3` are not in that build (`wav -> flac` comes back `unknown-format`, "it comes
with the audio family"). The other bundles have none of the media
calls and their pages need not ship `sublime-media.js`: the loaders do
not ask for it, `createMuxer` and `probe` throw "video and audio
containers are not in this build", and `remux` comes back
`unknown-format` with that message. In
`sublime-documents.wasm`, pictures a document holds are set in a PDF as in
the full module, except HEIC pictures (it has no HEIC decoder), which are
shown by their alt text and reported, as an unreadable picture is.

### Picking one: `bundles.json`

The zip carries `bundles.json`, every module in it with what it converts,
for a page that picks the smallest module covering a conversion:

```json
{
  "version": "1.2.0",
  "bundles": [
    {
      "file": "sublime-images-heic-threads.wasm",
      "families": ["heic", "images"],
      "variant": "threads",
      "loader": "sublime-threads.js",
      "files": ["sublime-threads.js", "sublime-threads-worker.js"],
      "fallback": ["sublime-images-heic-fast.wasm", "sublime-images-heic.wasm"],
      "formats": ["bmp", "cur", "heic", "ico", "jpeg", "pam", "pbm", "pgm", "png", "ppm", "qoi", "tga", "tiff", "webp"],
      "decodeAudio": false,
      "media": false,
      "encodeAudio": [],
      "audioEncoders": [],
      "bytes": 1399345,
      "brotli": 424781
    }
  ]
}
```

- `version`: the release's.
- `bundles`: the full modules (`sublime`, families all eleven) and each
  bundle, one entry per file.
- `file`: the file's name in the zip. `families`: the Cargo features
  it was built with (`DOCS/CONTRIBUTING.md` lists their formats).
- `variant`: `small` (built for size, runs anywhere), `fast` (128-bit
  SIMD), or `threads` (SIMD and threads; needs a cross-origin isolated
  page). `loader`: the script that loads it.
- `files`: every script to ship beside the module, the loader first:
  for `sublime-threads.js` its worker, `sublime-threads-worker.js`;
  `sublime-media.js` for a module with the media family,
  `sublime-trace.js` for one with the svg family, and
  `sublime-decode.js` for one with the audio or the media family (it
  holds `decodeAudio`'s and `createAudioEncoder`'s code; the loaders import
  each only for a module that has it). An updater that installs the
  module and these has all the module needs; `wasm/bundle.mjs
  --manifest` holds the list to the loaders' own imports.
- `fallback`: for a threaded module, the files its loader falls back to
  on a page that is not cross-origin isolated (`fallbackNames`), each
  an entry of its own with its own `files`.
- `formats`: the format ids it converts, as its `formats()` lists them.
  A conversion from one to another of them is in the file when it is in
  the full module.
- `bytes`: its size; `brotli`: compressed at quality 11, what a server
  sending brotli sends.
- `decodeAudio`: whether the module decodes audio (`decodeAudio`,
  `probeAudio`: the audio family; its loaders then import
  `sublime-decode.js`). `media`: whether it has the video and audio
  containers (`remux`, `probe`, `createMuxer`: the media family; its
  loaders then import `sublime-media.js`).
- `tracing`: whether it traces pictures into SVG (`openTracer`: the svg
  family; its loaders then import `sublime-trace.js`).
- `encodeAudio`: the audio formats `encodeAudio` writes in the module:
  `wav`, `aiff`, `flac`, `mp3` and `aac` with the audio family, and
  `m4a` (AAC in an M4A file) with media too; empty without audio.
- `audioEncoders`: the codecs `createAudioEncoder` makes packets of:
  `["aac"]` with the audio or the media family (`sublime-media*.wasm`
  too, whose `files` then name `sublime-decode.js`); empty otherwise.

To pick: keep the entries of the variant the page can run whose
`formats` hold both ends of the conversion, and take the smallest
`brotli`:

```js
const { bundles } = await (await fetch("./bundles.json")).json();
const pick = (from, to, variant) => bundles
  .filter((b) => b.variant === variant && b.formats.includes(from) && b.formats.includes(to))
  .sort((a, b) => a.brotli - b.brotli)[0];
pick("heic", "jpeg", "threads").file; // "sublime-images-heic-threads.wasm"
```

Why these: the document formats are most of the module (Pages, PDF, Word,
OpenDocument, RTF and their shared model), so `sublime-documents.wasm`
is still three quarters of the full one, while images, data, media and
audio (with the containers) each come to a sixth of it. HEIC is a bundle of its own because its
decoder and encoder (HEVC) are nearly as large as all the other image
formats together. Other sets are a build away (the families are Cargo
features, listed in `DOCS/CONTRIBUTING.md`), images with PDF for one:

```
CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$(pwd)/=" cargo build --release \
  --target wasm32-unknown-unknown --manifest-path wasm/Cargo.toml --features images,pdf
```

`scripts/check-bundles.sh` builds them all, tests each with
`wasm/bundle.mjs` (what it lists and refuses, a sample conversion of
each family, the hostile inputs it reads, its fast build writing the
same bytes, and its threaded build, through the threaded loader,
writing what the small one and the full threaded module write), holds
each to `wasm/size-budget-<bundle>`, `-fast` and `-threads`, and writes
`bundles.json` (`wasm/manifest.mjs`); `scripts/check-wasm.sh` runs it.

## The threaded module

A third build, `sublime-threads.wasm` (9.1 MB, 3.7 MB gzipped): the fast
module's code with the threads the command line has. The image readers
and writers split their work across cores (PNG's deflate, JPEG's bands,
lossless WebP's parts, HEIC's tiles and rows both ways) and write the
same bytes as the other two modules, whatever the number of threads. On
a 4000 by 3000 photograph in Firefox, with 8 threads, against the
browser's own canvas encoders and the fast module:

| | canvas | `sublime-fast.wasm` | `sublime-threads.wasm` |
|---|---|---|---|
| PNG to JPEG, quality 85 | 221 ms | 198 ms | 102 ms |
| JPEG to PNG | 451 ms | 558 ms | 194 ms |
| JPEG to WebP | 888 ms (lossy) | 244 ms (lossless) | 134 ms (lossless) |
| Pixels on a canvas to PNG | 425 ms | 963 ms | 274 ms |
| Pixels on a canvas to JPEG | 49 ms | 148 ms | 102 ms |
| HEIC to JPEG | cannot | 455 ms | 97 ms |
| HEIC to PNG | cannot | 880 ms | 162 ms |
| PNG to HEIC | cannot | 21.3 s | 4.1 s |

It is 1.6 to 2.3 times as fast as canvas where both can do the work, with
one exception: pixels already on a canvas reach JPEG faster through the
canvas (49 ms; reading them back with `getImageData` alone takes about
as long, before Sublime has started), so leave that one to the browser.
Chrome 158 gives the same picture. With 4 threads the lead over canvas
narrows to 1.5 times on the first two rows and canvas pixels to PNG is
level. Documents and data gain nothing: their converters run on one
thread everywhere. Every release's zip carries the module and its two
JavaScript files; `DOCS/benchmarks/wasm.md` has the measurements.

It has its own loader, two files beside the module, because threads make
every call asynchronous:

```js
import { SublimeThreads } from "./sublime-threads.js";
const sublime = await SublimeThreads.load(new URL("./sublime-threads.wasm", import.meta.url));
const bytes = new Uint8Array(await file.arrayBuffer());
const result = await sublime.convert(bytes, "png", "jpeg", { quality: 85 });
if (result.status === "converted" || result.status === "converted-with-loss") {
  download(result.bytes, "photo.jpg");
}
```

Ship `sublime-threads.wasm`, `sublime-threads.js`,
`sublime-threads-worker.js`, and, for the fallback below,
`sublime-fast.wasm` and `sublime.wasm`, all in one folder of the page's
own origin. The loader finds its worker script beside itself
(`import.meta.url`); a page that bundles `sublime-threads.js` into
another file passes the script's address as `options.worker`.

**What the page must send.** Threads share one memory, and a browser
gives a page shared memory (`SharedArrayBuffer`) only when it is
cross-origin isolated. The document and `sublime-threads-worker.js`
must both be served with:

```
Cross-Origin-Opener-Policy: same-origin
Cross-Origin-Embedder-Policy: require-corp
```

(`credentialless` in place of `require-corp` also isolates, in Chrome and
Firefox.) Under `require-corp` every resource the page embeds from
another origin must allow it (`Cross-Origin-Resource-Policy` or CORS), so
a page that loads nothing cross-origin needs the two headers and nothing
else; one with third-party scripts, images or frames must check each.
The worker script needs the embedder header because a browser refuses to
start a worker whose policy is weaker than its page's (Firefox and
Chrome both do; the loader's error then names the script and the
header); sending both headers for the whole folder is the simple way. A
host that cannot set headers (GitHub Pages) cannot use threads. If the
page has a Content-Security-Policy, `worker-src` must allow the folder
(`'self'`) and `script-src` WebAssembly (`'wasm-unsafe-eval'`), as for
the other modules. `self.crossOriginIsolated` says whether it worked.
It was tested in Firefox 162, Chrome 158 and node 26. By their
release notes it needs Chrome or Edge 92, Firefox 89, Safari 16.4
(shared memory and 128-bit SIMD together), or node 16.4; Safari has not
been tried.

**The fallback.** Where threads cannot run (`crossOriginIsolated` is
false, or there is no `SharedArrayBuffer`), `load` does not fail: it
loads `sublime-fast.wasm` from beside the URL it was given, or
`sublime.wasm` if the engine refuses that one (no SIMD), and runs it in
one worker behind the same asynchronous API. The threaded module is not
downloaded in that case. So one code path serves every visitor:

```js
const sublime = await SublimeThreads.load("/sublime/sublime-threads.wasm");
sublime.threaded; // true: threads. false: the fallback, one thread.
sublime.module;   // "sublime-threads.wasm", "sublime-fast.wasm" or "sublime.wasm"
sublime.threads;  // threads converting at once (1 in the fallback)
sublime.workers;  // workers started
```

`options.fallback` names other sources (URLs, Responses or bytes, tried
in order; it is needed when the module is given as bytes, which have no
folder), and `fallback: false` makes `load` reject instead, with an
error that names the two headers. `SublimeThreads.supported()` answers
beforehand without loading anything.

**Workers, and how many.** `threads` is how many threads convert at
once: `navigator.hardwareConcurrency`, capped at 8 (4 where the engine
does not say). `{ threads: n }` overrides it, from 1 to 32. Past 8 only
HEIC encoding still gains (a 12-megapixel photograph at `effort: "fast"`
in node: 4.5 s on 4 threads, 2.6 on 8, 1.9 on 16), and every thread is
two workers held for the life of the page, which is why the cap is
there. `load` starts `2 * threads + 3` workers, all of them before it
resolves: one holds the conversion (a conversion waits for its threads,
and a page's main thread may not wait), and `2 * threads + 2` are the
pool, asleep until the module starts a thread. Twice the thread count,
because a reader and a writer run at once and each may use every thread
(HEIC to JPEG at 8 threads has 16 busy). So the default on a machine
with 8 or more cores is 19 workers, on 4 cores 11; `{ pool: n }` sets
the pool's size apart from `threads`. They are started up front because
a thread that is busy converting cannot wait for the browser to start a
worker. Nothing is started on demand in normal use; if a conversion ever
finds the whole pool busy, the page starts one more worker for it (the
thread waits some tens of milliseconds, once, and the worker stays), up
to `2 * pool + 16`. Starting the default 19 takes about 40 to 90 ms. The
fallback is one worker. `sublime.close()` ends them all.

**The API** is `Sublime`'s (above), every method returning a promise:

- `SublimeThreads.load(source, options)`: `source` is a URL, a
  `Response`, or the bytes of `sublime-threads.wasm`. `options`:
  `threads`, `pool`, `fallback` (above); `worker`, the URL of
  `sublime-threads-worker.js` when it is not beside `sublime-threads.js`
  (same origin); `maximumMemory`, the most bytes the shared memory may
  grow to (4 GiB by default; a shared memory reserves its maximum as
  address space when it is made, and where the engine refuses, a phone or
  a 32-bit browser, the loader halves it until it is granted).
- `await sublime.convert(bytes, from, to, options)`: the same result
  object. Calls made together run one after another, in order. The input
  (a `Uint8Array`, any other typed array or `DataView`, or an
  `ArrayBuffer`) is written straight into the shared memory and the
  result read straight out of it, one copy each way; `result.bytes` is an
  ordinary `Uint8Array` you own.
- `await sublime.encodeAudio(pcm, spec, to, options)`: samples in hand
  written as an audio file, as on `Sublime` (see MP3 and samples from an
  AudioBuffer above); frames are analysed on the pool's threads.
- `await sublime.probeImage(bytes, from)`: an image's size as displayed
  and as stored, and its orientation, as on `Sublime` (see Image size and
  orientation above); rejects with the reason.
- `await sublime.encodeRGBA(width, height, pixels, to, options)` and
  `encodeRGB`: pixels in hand written as an image, as on `Sublime` (see
  Pixels from a canvas above): the same pixel format, the same holders
  (`ImageData.data`'s `Uint8ClampedArray`, a `Uint8Array`, any typed
  array, a `DataView`, an `ArrayBuffer`), the same options, resizing
  included, and the same bytes out. The pixels go from the array you
  pass into the shared memory in one copy, with no PAM built in between.
  What does not hold a buffer rejects with a `TypeError`.
- **`copy: false` has no effect here**: it is accepted, so the same
  options object serves both loaders, and `result.bytes` is a copy all
  the same. On `Sublime` it returns a view of the module's memory. This
  module's memory is a `SharedArrayBuffer` that its workers write to,
  and a view of one is of little use to a page: `Blob`, `fetch` bodies
  and transfers refuse views of shared memory, and the bytes under it
  change at the next call without this thread being told. The copy costs what it does there, about 6 ms for 48 MB. With
  the fallback the result reaches the page from a worker by message, so
  it is a copy too.
- `await sublime.formats()`, `paths()`, `formatFor(fileName)`,
  `addFont(bytes, { face })`, `fonts()`, `clearFonts()`,
  `uncovered(text)`: as on `Sublime`. `addFont` rejects where `Sublime`'s
  throws.
- `await sublime.ready()`, `sublime.close()`,
  `await sublime.peakThreads()` (the most pool workers busy at once so
  far, to size a pool by), and `sublime.memoryBytes` (the shared memory's
  size now; see Memory below).

**Memory, and smaller machines.** One memory serves every thread, and
three things about it differ from the other modules.

- *The reservation.* A shared memory must state its maximum when it is
  made, and the engine reserves that much address space at once (address
  space, not RAM: nothing is committed until the module uses it). The
  loader asks for 4 GiB, as far as the other modules can grow. Where the
  engine refuses (a 32-bit browser, a phone, a tab already holding
  several large memories) it halves the request, 2 GiB, 1 GiB, 512 MiB,
  256 MiB, and `load` rejects only if 256 MiB is refused too.
  `maximumMemory` (bytes) starts lower: the first request is that, and a
  conversion can never take more.
- *Growth.* The memory starts at under 2 MiB and grows as conversions
  need it, by the module's own allocator (which also sees to it that a
  thread knows of a growth another thread made before it uses the new
  pages: V8 tells it late, and the bulk memory instructions would trap); it never shrinks, as no
  WebAssembly memory does, so the tab keeps the high-water mark of its
  largest conversion until `close()`, or a crash, drops the memory and
  the workers together. During a call it holds the input, the output and
  the working buffers; afterwards the last output stays until the next
  call. Measured after one conversion of a 12-megapixel photograph on 8
  threads (`sublime.memoryBytes`, node): PNG to JPEG 48 MiB, JPEG to PNG
  88, 48 MB of RGBA pixels to PNG 120, HEIC to PNG 96, PNG to HEIC 82;
  on 2 threads 39 to 105. Each running thread adds its 2 MiB stack and
  its buffers, which is the difference. A conversion that reaches the
  maximum fails, usually as a crash (`crashed: true`), and the memory is
  then made again, empty.
- *Workers.* `2 * threads + 3`, all started by `load` and kept:

  | `threads` | 1 | 2 | 3 | 4 | 6 | 8 | 16 |
  |---|---|---|---|---|---|---|---|
  | workers | 5 | 7 | 9 | 11 | 15 | 19 | 35 |

  Each is an instance of the module on the shared memory, so they share
  the compiled code and the heap; what a worker costs beyond that is the
  browser's own (its JavaScript context and thread), which was not
  measured.

On a phone or a machine with few cores, ask for less than the default.
`hardwareConcurrency` counts a phone's efficiency cores, which add
little, and a page that takes every core leaves none for its own
interface. A starting point, not measured on phones:

```js
const cores = navigator.hardwareConcurrency || 4;
const small = cores <= 4 || /Mobi|Android|iPhone|iPad/.test(navigator.userAgent);
const sublime = await SublimeThreads.load(url, small
  ? { threads: Math.max(2, Math.min(4, cores >> 1)), maximumMemory: 2 ** 30 }
  : {});
```

That is 2 threads on 7 workers for a 4-core machine and 4 on 11 for an
8-core phone, with a 1 GiB ceiling, eight times what the 12-megapixel
conversions above use. Two threads take these conversions to between a
third and two thirds of the fast module's time, and four to between a
quarter and 60% (HEIC encoding to a half and to 28%). `threads: 1` is the fast module with
the conversion off the main thread and 5 workers; without isolation the
fallback does the same on one. To give the memory back between uses,
`close()` and `load` again: the compiled module is the cost, the
download is cached.

**After a crash.** A trap on any thread cannot be recovered from in
place: the other threads would wait for ever on the one that died. The
loader ends every worker, drops the memory, and makes both again from the
compiled module (about as long as the first start, without the download).
The call in flight resolves with `status: "failed"` and `crashed: true`,
its message carrying the engine's error and, for a panic, the panic's own
text; calls made afterwards wait for the new workers by themselves (no
`ready()` needed). As with `Sublime`, the new memory holds no fonts.
`await sublime.crash("thread")` (or `"converter"`) forces a real trap,
for testing a page's handling. `await sublime.stressMemory(threads,
rounds)` is for the module's own tests (`wasm/threads-stress.mjs`, the
full threaded module only): its
threads ask for memory while the memory grows, and it resolves to
`{ crashed, set }` or `{ crashed: true, message }`.

**Build it.** The target is `wasm32-wasip1-threads`: on stable Rust it is
the one WebAssembly target whose standard library has `std::thread`.

```
rustup target add wasm32-wasip1-threads
RUSTFLAGS="-C target-feature=+simd128 -C link-arg=--max-memory=4294967296" cargo build \
  --profile fast --features threads --target wasm32-wasip1-threads --manifest-path wasm/Cargo.toml
```

It lands at `wasm/target/wasm32-wasip1-threads/fast/sublime_wasm.wasm`.
`scripts/check-wasm.sh` builds it with the other two, runs
`wasm/threads.mjs` (the smoke and hostile-input checks through the
loader, a trap on a thread and in the conversion worker, a pool that is
too small, and the fallback to each other module) and `wasm/agree.mjs`
(the same bytes as the other two, at 2, 5 and 8 threads), and holds it
to `wasm/size-budget-threads`.

**How it works.** The module imports its memory, shared, and is
instantiated once per worker on that one memory; each instance is a
thread. When the library calls `std::thread::scope`, the standard
library asks the host for a thread through one import, `wasi`
`thread-spawn`; the loader's answer is to wake a sleeping pool worker
(`Atomics.notify` on a word of a small shared control block), which
calls the module's `wasi_thread_start` export. No message passes and no
event loop turns, so it works while every thread involved is busy. The
thread count the library's writers split by is given by the loader
(`set_threads`), since a module cannot ask the machine. The module's
other imports are the thirteen `wasi_snapshot_preview1` functions the
Rust standard library and its C library link against, answered in
`sublime-threads-worker.js` without reaching a file, the network or the
page:

- `clock_time_get`: the clock, for the standard library's timed waits.
- `random_get`: `crypto.getRandomValues`, the seed of hash maps.
- `environ_sizes_get`, `environ_get`: one variable,
  `RUST_MIN_STACK=2097152`, so each thread has the 2 MiB stack it has on
  the command line.
- `fd_write`: standard output and error, kept in a buffer; a panic's
  message reaches the page through it (in `result.message`).
- `fd_fdstat_get`: says the three standard streams are character devices.
- `fd_prestat_get`, `fd_prestat_dir_name`: say that the module was given
  no directory, so no path can be opened.
- `path_open`, `fd_read`, `fd_close`: never reached for that reason; they
  fail.
- `sched_yield`: returns.
- `proc_exit`: throws, which ends the call as a crash.

The crate also brings this module an allocator (the `allocator` module
at the end of `src/lib.rs`, the rest of the crate's `unsafe`): the
target's C library has one heap behind one lock, and the HEIC encoder,
which allocates fifteen million small blocks for a 12-megapixel picture,
spent its threads waiting on it (16 threads were slower than 4). Small
blocks are now kept in free lists that threads do not share.

## Build it

```
rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown --manifest-path wasm/Cargo.toml
RUSTFLAGS="-C target-feature=+simd128" cargo build --profile fast \
  --target wasm32-unknown-unknown --manifest-path wasm/Cargo.toml
node wasm/smoke.mjs
```

The small module lands at
`wasm/target/wasm32-unknown-unknown/release/sublime_wasm.wasm` and the
fast one at `wasm/target/wasm32-unknown-unknown/fast/sublime_wasm.wasm`;
`scripts/check-wasm.sh` builds both, runs the smoke, hostile and media
tests (`media.mjs`: the containers, `remux`, `probe` and the muxer) on
each, checks that they write the same bytes, and holds each to its size
budget. Every release publishes `sublime-<version>-wasm.zip` with both
modules, the JavaScript, this page, and the licenses, built from the same
commit as the binaries.

## How it works

The crate (`src/lib.rs`) exports a few C-ABI functions over the module's
linear memory: `alloc`/`dealloc` for the host's buffers, `convert` and
`convert_with` (the same with options as `key=value` lines),
`encode_pixels` (pixels in, an image out), the media calls (`file_begin`,
`file_feed`, `file_plan`, `file_info` and `file_end` for a file that stays
with the host; `mux_open`, `mux_track`, `mux_chunk`, `mux_finish` and
`mux_close` for the push muxer; `src/media.rs` has how each works), readers
for the output, message, warning, loss, and aux buffers, and `add_font`,
`fonts`, `clear_fonts`, and `uncovered` for the fonts (`add_font` takes
over the buffer it is given, which is how a font is held once). It calls the library's
planner and converters directly; multi-step paths run one step at a time
through in-memory buffers, since the browser offers no threads to the
module. It is the one place in Sublime with `unsafe`: the lines that turn
the host's pointer and length into a slice, the one that reclaims a
buffer, and the call of its one import, documented in place. The module
imports one function, `sublime.progress(fraction)`, which a long call
(`convert`, `encode_audio`) calls once each whole percent at most; the
loaders define it (`Sublime.imports(host)`), and a page that
instantiates the module itself gives it as `{ sublime: { progress() {} } }`.
