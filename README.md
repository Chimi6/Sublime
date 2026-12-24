# Sublime

Universal efficient file conversion. One binary, zero runtime dependencies.
Apple Pages and Numbers, Word, Excel, OpenDocument, EPUB, Markdown, HTML,
RTF, PDF (its text, and its pages drawn as pictures), plain text, CSV, JSON,
YAML and other data, SQLite databases, NumPy arrays, contacts and calendars,
images (animations, HEIC and SVG among them), sound, and video containers
today; the formats and a map are in
`DOCS/FORMATS.md`, and every path with its fidelity in
`DOCS/CONVERSIONS.md`, and language and script support in
`DOCS/LANGUAGES.md`.

    sublime convert input.csv output.json
    sublime check csv json
    sublime formats
    sublime paths

## Install

Download the archive for your platform from the
[Releases](https://github.com/Chimi6/Sublime/releases) page, verify it
against `SHA256SUMS`, and put the `sublime` binary on your `PATH`. Or
build from source with `cargo install --path .` (Rust 1.85 or newer).

| Archive | Platform |
|---|---|
| `x86_64-unknown-linux-musl` | Linux, Intel or AMD: one static file for any distribution |
| `aarch64-unknown-linux-musl` | Linux, ARM: the same |
| `x86_64-apple-darwin`, `aarch64-apple-darwin` | macOS Intel, Apple silicon |
| `x86_64-pc-windows-msvc` | Windows, nothing else to install |
| `wasm` | any browser (see below) |

The Linux names say musl because they did through 1.8.0; the binaries
are linked with glibc since, which is faster (`NOTICE` has its licence).

### A smaller binary

The formats come in families, and a build can have some of them only:

    cargo build --release --no-default-features --features images,data

Name the families you want; naming none (a plain `cargo build`) builds
every one. They are `data` (CSV, TSV, JSON, JSON Lines, YAML, TOML, XML, INI,
MessagePack, CBOR, Apple
property lists), `data-extra` (NumPy, vCard, iCalendar, SQLite databases read; with `data`),
`spreadsheets` (Excel, OpenDocument spreadsheet), `documents` (Markdown,
HTML, text, Word, OpenDocument text, RTF, EPUB), `pdf`, `iwork` (Pages,
Numbers), `images` (PNG, JPEG, WebP, BMP, TGA, QOI, Netpbm, ICO, TIFF, and
a GIF's first frame), `animation` (GIF, APNG and WebP with every frame, read and written),
`heic`, `svg` (SVG drawn to any image format, and any picture traced into SVG), `pdf-render` (PDF pages drawn to any image format), `audio` (WAV, AIFF, FLAC, MP3, AAC), `media` (the video and audio containers, copied without decoding: MP4, MOV, M4A, 3GP, Matroska, WebM, Ogg, Opus, MPEG-TS; and subtitles, as their tracks and as SubRip and WebVTT files), `wma` (Windows Media Audio, read; with `audio` and `media`), and `game` (N64 ROMs). A conversion is in the build when both its
formats' families are; `sublime formats` lists what the build converts
and names what it leaves out, and a format left out is refused as "not in
this build". On Linux the full binary is 10.4 MB; `images,data` is 1.8 MB,
`images` 1.4 MB, `data,spreadsheets` 1.6 MB, and `documents,pdf,iwork`
4.9 MB. `DOCS/CONTRIBUTING.md` lists every format's family.

## Binary or browser

| | `sublime` binary | `sublime.wasm` |
|---|---|---|
| Runs | on your machine, in scripts and pipelines | on a web page, on the visitor's machine |
| Input | files, stdin, any size, streamed | bytes in memory, whole file at once |
| Reach | every format and path | every format and path |
| Reports | loss and timing per step | a status and one message |

See `DOCS/` for project state, changelog, supported formats, and contributing.

## In the browser

The same converter ships as a WebAssembly module: every format and path,
running on the visitor's machine with nothing uploaded. Each release
publishes `sublime-<version>-wasm.zip` with `sublime.wasm`, a small
`sublime.js` that loads it, and a working page; `sublime-fast.wasm` in
the same zip is the same converter built for speed (about twice as fast
on images, 60% larger, for browsers from 2021 on and Safari 16.4). Ten
bundles beside them carry some formats only, for a page that needs no
more: `sublime-images.wasm` (220 KB with brotli, against 2.1 MB for the
whole), `sublime-images-heic.wasm`, `sublime-images-svg.wasm`, `sublime-images-animation.wasm`, `sublime-pdf.wasm` (PDF pages drawn), `sublime-audio.wasm` (audio files and
the containers), `sublime-media.wasm` (the video and audio containers
alone, for a page that remuxes, cuts or muxes video),
`sublime-data.wasm`, `sublime-data-extra.wasm` and `sublime-documents.wasm`, the image, audio and
media ones threaded too; `bundles.json` lists them all for a page to pick from.
See `wasm/README.md`.

    import { Sublime } from "./sublime.js";
    const sublime = await Sublime.load("./sublime.wasm");
    const { status, bytes } = sublime.convert(input, "pages", "docx");

## License

AGPL-3.0-or-later. Free for any use; if you build on it and distribute the
result or run it as a service, share your changes under the same terms. See
`LICENSING.md` for the plain-words version and what to do if that does not
fit your situation.
