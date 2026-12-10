# Sublime in the browser

`sublime.wasm` is the whole converter as a WebAssembly module: every
format and path the command line has, running inside the visitor's
browser. Files never leave their machine. The module has no dependencies
and no JavaScript beyond the one small file that moves bytes in and out.

## Use it on a page

Put `sublime.wasm` and `sublime.js` next to your page and:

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
  with anything the converters warned of in this file (an image not
  found, raw HTML dropped); a value out of range fails the conversion.
  `status` is `converted`, `converted-with-loss`, `failed` (the message
  is the error), `no-path`, or `unknown-format`. With
  `converted-with-loss` the message says what the path may lose, for any
  file, and then, after `In this file:`, what this one did lose;
  `losses` is that second part as an array, empty when nothing was
  reported lost. `uncovered` is `null`, or for a PDF written without a
  font for some of its text, what was missing (see Fonts below).
  `bytes` is a `Uint8Array` you own. `parts` is how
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
- `sublime.formats()`: `[{ id, name, extensions, category, read_options,
  write_options }]`. The two arrays hold the options that mean something
  when the format is read or written, as data to build controls from
  (see Options below).
- `sublime.addFont(bytes, { face })`, `sublime.fonts()`,
  `sublime.clearFonts()`, `sublime.uncovered(text)`: fonts for written
  PDFs (see Fonts below).
- `sublime.paths()`: `[{ from, to, fidelity }]`.
- `sublime.formatFor(fileName)`: a format id from the extension, or null.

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
  on the command line.
- `type`: `integer` (with `min`, and `max` when there is one), `number`
  (`scale`: with `min`, which the value must be above), `choice` (with
  `values`, the strings allowed), or `text` (`sizes` is sizes between
  commas; an array of numbers is joined so).
- `default`: what is used when the option is absent, where that is one
  fixed value (`quality` differs by format; `effort` is `balanced`).
  Absent otherwise: `sheet` and `page` then read the first or every
  part, and `delimiter` is detected when read and a comma when written.
- `description`: one line for a label or tooltip.

The options are `quality`, `effort`, `sheet`, `page`, and `delimiter`,
and the resize options every image writer takes: `width`, `height`,
`fit` (`contain`, `cover`, `fill`, `inside`), `scale`, and for ICO
`sizes` (see `DOCS/RESIZING.md`).
For a conversion, offer the source format's `read_options` and the
target's `write_options`; one that the path chosen does not use comes
back in `warnings`. Two of the command line's flags are not here because
they mean nothing in the module: `--jobs` (the module has one thread)
and `--font` (it names a file; the module takes fonts through `addFont`,
and `font` as an option fails with a message saying so).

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

## The fast module

The zip holds two builds of the same converter. `sublime.wasm` is built
for size (3.1 MB, 1.3 MB gzipped) and runs wherever WebAssembly does.
`sublime-fast.wasm` is built for speed, with 128-bit SIMD (5.0 MB, 1.8 MB
gzipped): it takes half to two thirds of the time on images (a quarter
for lossless WebP, about half for HEIC encoding) and as little as a third
on large workbooks and documents, and writes the same bytes. In Firefox
it is level with the browser's own canvas encoders on PNG to JPEG and
JPEG to PNG. It needs Chrome or Edge 91, Firefox 89, Safari 16.4, or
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
formats. The zip holds four bundles beside the full modules, each small
and fast like them (`-fast` is the fast build, with the same fallback):

| Bundle | Formats | Small: bytes, gzip, brotli | Fast: bytes, gzip, brotli |
|---|---|---|---|
| `sublime.wasm` | every one | 3,113,983, 1,328,778, 1,052,247 | 5,000,153, 1,839,469, 1,390,279 |
| `sublime-images.wasm` | PNG, JPEG, WebP, BMP, TGA, QOI, Netpbm, ICO and CUR, TIFF | 444,275, 191,149, 161,379 | 650,125, 248,762, 202,416 |
| `sublime-images-heic.wasm` | the same and HEIC | 753,006, 316,028, 260,853 | 1,197,300, 438,336, 344,972 |
| `sublime-data.wasm` | CSV, TSV, JSON, JSON Lines, YAML, TOML, XML, Excel, OpenDocument spreadsheet | 551,458, 242,089, 201,796 | 855,641, 330,127, 258,392 |
| `sublime-documents.wasm` | Markdown, HTML, text, Word, OpenDocument text, RTF, EPUB, PDF, Pages, Numbers | 2,584,409, 1,120,661, 894,172 | 4,041,488, 1,514,410, 1,153,856 |

A bundle converts between its own formats exactly as the full module
does, byte for byte, and loads the same way:

```js
const sublime = await Sublime.load(new URL("./sublime-images.wasm", import.meta.url));
```

What it leaves out it says so of. `formats()` and `paths()` list only
what the bundle converts (so `formatFor("photo.heic")` is `null` in
`sublime-images.wasm`), and `convert` with a format it leaves out comes
back `unknown-format` with a message naming the bundle's families:
`'heic' (HEIC image) is not in this build: it comes with the heic family,
and this build has the images family`. A bundle without PDF
(`images`, `images-heic`, `data`) has no fonts to take: `addFont` throws
"fonts are for writing PDF, which is not in this build" and
`uncovered(text)` finds nothing. In `sublime-documents.wasm`, pictures a
document holds are set in a PDF as in the full module, except HEIC
pictures (it has no HEIC decoder), which are shown by their alt text and
reported, as an unreadable picture is.

Why these four: the document formats are most of the module (Pages, PDF,
Word, OpenDocument, RTF and their shared model), so `sublime-documents.wasm`
is still five sixths of the full one, while images and data come to a
sixth or a seventh of it. HEIC is a bundle of its own because its decoder
and encoder (HEVC) are as large as all the other image formats together.
Other sets are a build away (the families are Cargo features, listed in
`DOCS/CONTRIBUTING.md`):

```
CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$(pwd)/=" cargo build --release \
  --target wasm32-unknown-unknown --manifest-path wasm/Cargo.toml --features images,pdf
```

which is images with PDF (an image into a PDF page, a scan's image out):
444,275, 191,160, 161,560 | 650,123, 248,757, 202,199_PDF. `scripts/check-bundles.sh` builds the four, tests each
with `wasm/bundle.mjs` (what it lists and refuses, a sample conversion of
each family, the hostile inputs it reads, the small and fast builds
agreeing), and holds each to `wasm/size-budget-<bundle>` and
`wasm/size-budget-<bundle>-fast`; `scripts/check-wasm.sh` runs it.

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
`scripts/check-wasm.sh` builds both, runs the smoke and hostile tests on
each, checks that they write the same bytes, and holds each to its size
budget. Every release publishes `sublime-<version>-wasm.zip` with both
modules, the JavaScript, this page, and the licenses, built from the same
commit as the binaries.

## How it works

The crate (`src/lib.rs`) exports a few C-ABI functions over the module's
linear memory: `alloc`/`dealloc` for the host's buffers, `convert` and
`convert_with` (the same with options as `key=value` lines), readers
for the output, message, warning, and loss buffers, and `add_font`,
`fonts`, `clear_fonts`, and `uncovered` for the fonts (`add_font` takes
over the buffer it is given, which is how a font is held once). It calls the library's
planner and converters directly; multi-step paths run one step at a time
through in-memory buffers, since the browser offers no threads to the
module. It is the one place in Sublime with `unsafe`: the lines that turn
the host's pointer and length into a slice, and the one that reclaims a
buffer, documented in place.
