# Contributing

## Principles

- Zero runtime dependencies. See `DEPENDENCIES.md` before proposing one.
- The library never prints. It emits events through the `Context` it is given.
- Full transparency on loss. Declared fidelity says what may be lost; the
  conversion report says what was.
- Prefer our own implementation. Benchmark it against the conventional crate.

## Code style

- One action per line. Prefer a named intermediate variable over a nested call.
- Descriptive names. No single-letter names outside tiny closures.
- No `unsafe` (forbidden in `Cargo.toml`). No `unwrap()` or `expect()` outside tests.
  The one exception is the `wasm/` crate: `wasm/src/lib.rs`, the
  WebAssembly boundary, where the host's pointers become slices, and at
  its end the threaded module's allocator, each block with its safety
  note; and the export attributes of `wasm/examples/simd_check.rs`.
- Vector kernels (`src/simd/`, compiled only into the fast and the
  threaded WebAssembly modules: `wasm32` with `simd128`) are not an
  exception, and
  `unsafe_code` stays `forbid`: WebAssembly's vector intrinsics are safe
  functions where the feature is on, and a kernel reads and writes
  through arrays and slices like any other code (sixteen bytes taken as
  an integer compile to one `v128.load`). The rules for one:
  - It replaces the start of a scalar loop that stays where it was, in
    the codec. That loop is the reference: the only code on every other
    target, and what finishes a row the kernel leaves short.
  - It writes exactly the bytes the loop writes, for every input, not
    only the valid ones. `src/simd/check.rs` runs each kernel beside its
    loop on pseudo-random input of every length; `cargo test` runs that
    natively (where it can only check itself) and `scripts/check-wasm.sh`
    runs it inside node on the kernels themselves, and holds the three
    modules to the same bytes at every image width (`wasm/agree.mjs`).
    A new kernel goes in both.
  - It is kept only for a measured gain of 5% or more on a whole
    conversion, recorded with the rejected ones in
    `DOCS/benchmarks/wasm.md`. No relaxed-SIMD instructions: Firefox
    does not have them on.
- `cargo fmt` (here and in `wasm/`), `cargo clippy --all-targets -- -D warnings`, and `cargo test`
  must pass before every commit. A change that touches the library also
  runs `scripts/check-wasm.sh` (the three modules build, their smoke
  tests pass, they convert to the same bytes, and they fit
  `wasm/size-budget`, `wasm/size-budget-fast` and
  `wasm/size-budget-threads`; it needs the targets
  `wasm32-unknown-unknown` and `wasm32-wasip1-threads`). A reader or
  writer that starts threads asks `crate::threads` whether it may and how
  many (`AVAILABLE`, `count!()`), never the standard library directly:
  the threaded module's count comes from its host.

## Where format knowledge lives

Every format's reading and writing code lives in `src/io/<format>/` and
knows nothing about conversion: a reader or parser yields records, tokens,
or events; a writer renders them. Converters in `src/converters/` only
compose those pieces. When a second converter needs the same format, it
reuses the module rather than parsing again. `io::csv`, `io::json`,
`io::markdown`, and `io::html` all follow this shape.

When a format has a published specification with conformance examples,
commit the examples under `tests/fixtures/<format>/` and run them as a test;
the specification is the reviewer.

## Adding a format or converter

Seven places, and the compiler or a test catches anything you miss.

1. `src/format/formats.rs`: add a `pub static` for the format if it is new.
   Give it an id, display name, extensions, magic bytes if the format has a
   reliable signature, and a category (data, document, image, audio, video,
   archive). Categories only group listings and docs; code stays flat.
   Then put it in its family in `src/families.rs` (see Format families
   below); `families::tests` fails for a format in none.
2. `src/converters/<from>_to_<to>.rs`: a struct implementing `Converter`
   (write `convert`), and a `const fn entry` on it returning the `Entry`
   that declares `name`, `from`, `to`, `fidelity`, and `tier`: data the
   planner reads without running your code. Stream through the `Input`
   and the `Write` you are given. Call
   `context.loss(...)` for every loss, `context.warning(...)` for tolerated
   oddities, `context.progress(...)` every few thousand records.
3. `src/converters/mod.rs`: one `pub mod` line, gated on the families
   whose converters need the module (and `src/io/mod.rs` the same for a
   new reader or writer).
4. `src/registry.rs`: your `entry()` in `CONVERTERS`, gated on the
   families of its two formats.
5. `tests/fixtures/<format>/`: real sample files, including nasty ones.
6. `cargo run --release -- paths --markdown > DOCS/FORMATS.md` and
   `cargo run --release -- paths --conversions > DOCS/CONVERSIONS.md`, and
   commit both.

Then add a line to `CHANGELOG.md` and, if the work changes direction, to
`STATE.md`. What the format leaves out or gets wrong goes in its
`DOCS/formats/<format>.md` and as an entry under Tech Debt in `STATE.md`,
and so does any benchmark line that fails; remove the entry when it is
fixed.

## Format families

Every format belongs to one family (FLAC, which `media` also carries, is
the one exception: see below), a Cargo feature, so that a build can
leave families out (`cargo build --release --features images,data`; the
browser bundles in `wasm/README.md` are such builds). A build that names
no family has all of them: that is the default, and it is not a `default`
feature list because cargo hashes enabled features into the symbols and
the release binary would change. Each family turns on `trimmed`, the one
switch the code reads.

| Family | Formats |
|---|---|
| `data` | CSV, TSV, JSON, JSON Lines, YAML, TOML, XML, INI, MessagePack, CBOR, property lists (XML and binary) |
| `data-extra` | SQLite (read), NumPy arrays (npy, npz), vCard, iCalendar: apart from `data` for the size of its bundle (turns `data` on) |
| `spreadsheets` | Excel (xlsx), OpenDocument spreadsheet (ods) |
| `documents` | Markdown, Markdown events (markdown-json), HTML, text, Word (docx), OpenDocument text (odt), RTF, EPUB |
| `pdf` | PDF (and the fonts it is set in) |
| `iwork` | Pages, pages-json, Numbers |
| `images` | PNG, GIF (read, its first frame), JPEG, WebP, BMP, TGA, QOI, PBM, PGM, PPM, PAM, ICO, CUR, TIFF |
| `heic` | HEIC (turns `images` on) |
| `pdf-render` | no format of its own: PDF pages drawn as pictures (turns `pdf` and `images` on; without it a PDF gives only the largest image on a page) |
| `svg` | SVG, drawn by our own renderer, and pictures traced into it (turns `images` on; shares the font reader with `pdf`) |
| `animation` | APNG, and GIF, WebP and PNG with every frame, read and written, the GIF writer among them (turns `images` on) |
| `audio` | WAV, AIFF, FLAC, MP3, AAC (ADTS); and the ALAC, Vorbis and Opus decoders (no format of their own: they are the sound of M4A, Ogg and Matroska files, decoded when `media` is in the build too) |
| `media` | The video and audio containers, copied stream for stream: MP4, MOV, M4A, 3GP, Matroska (mkv), WebM, Ogg, Opus, MPEG-TS; subtitle files (SubRip, WebVTT, SubStation Alpha read); and FLAC files as streams (carried: `audio`'s format, no codec) |
| `wma` | Windows Media Audio 1 and 2 (`.wma`, and the sound of `.asf` and `.wmv`), read (turns `audio` and `media` on; see Leaving Windows Media Audio out) |
| `game` | z64, v64, n64 |

The rule is one line: a converter is in a build when the families of
both its formats are. So a registry line carries the gate of its two
families, written for the full build too:

    #[cfg(any(all(feature = "data", feature = "documents"), not(feature = "trimmed")))]
    rows_document::CSV_TO_MARKDOWN.entry(),

(one family: `#[cfg(any(feature = "images", not(feature = "trimmed")))]`).
A module in `src/io/mod.rs` or `src/converters/mod.rs` is gated on the
families whose converters use it, any of them; one used by code every
build has (the command line, the planner, the document model) is not
gated. A converter type that serves several families (one `ToOds` for
CSV, Excel, Markdown and Numbers sources) gates the arms of the families
that may be out, each with a twin that says "not in this build", so the
code of a left-out family is not kept alive by the type. Without PDF,
`src/io/absent/` stands in for the font and PDF modules: the few items
code every build has names. Without media, `src/lib.rs` keeps of
`src/media` only `media::options` (the stream-copy options, which the
conversion options and the command line name in every build). The ISO
BMFF box reader, `io::isobmff::boxes`, is HEIF's too: `io::isobmff` is
compiled with `media` or `heic`, and its other modules (`demux`, `entry`,
`index`, `mux`, `remux`, `tags`) with `media` only. The WebAssembly crate
reads the same switches (`wasm/Cargo.toml`): its media exports (`file_*`,
`mux_*`, `demux_*`, `aux_*`) are in modules with media only, and the loaders
import `sublime-media.js` only for a module that has them.

### Images and animation

A page that converts photos should not carry palettes, dithering and an
encoder of frames, so `images` has only what reads an animation as a still
image: `io::gif::{reader, lzw}`, `io::webp::animation`, and the model and
canvas they share (`image::animation`). It takes the first frame of a GIF, a
WebP or a PNG and reports the others as a loss. `animation` adds the rest:
`image::planner`, `io::gif::{compress, palette, writer}`,
`io::png::animation`, `io::webp::frames`, `converters::frames`, the `apng`
format, and in the module `openAnimation` and `createAnimationEncoder`. GIF
is `images`' format, read there and not written: the codec table has no writer
for it without `animation`, and `png -> gif` says which family brings one.

### Audio and media

The containers copy streams and decode nothing, so `media` alone builds
with no audio codec but the AAC encoder (below): no sample hub, no WAV, AIFF, FLAC or MP3 reader or
writer. What the two families share is small, and is compiled when
either is in the build (`any(feature = "audio", feature = "media",
not(feature = "trimmed"))`):

- `src/audio` itself, and in it `metadata` (tags and pictures, which
  every container's tags are read into), `source` (`Source`, `Seekable`:
  where a reader's bytes come from), and in `mod.rs` `Layout`, `Notes`,
  `AudioError` and `cannot_hold` (`media::stream` re-exports the last
  three as its own).
- `io::flac` itself, and in it `header` (a frame's header: the packet
  reader and Ogg FLAC find and time frames by it), `crc`, `meta` (the
  stream description, Vorbis comments and picture blocks, which Ogg
  uses for every codec's tags, and `read_blocks`), and `md5` (nothing
  in a media-only build calls it but the tests, which take it of
  packets).
- `converters::source` (`File`, a converter's input as a `Source`, and
  `AudioError` as a `ConvertError`).
- The AAC encoder, for `createAudioEncoder` on a page that exports video:
  `io::aacenc` but for `AdtsWriter` and `M4aWriter`, and what it reads,
  `io::aac::tables`, `io::aac::SAMPLE_RATES` and `io::mp3::bits`. No
  converter of a media-only build uses it: it adds no `convert`, `remux`
  or `encodeAudio` route.

Audio only (`any(feature = "audio", not(feature = "trimmed"))`), and so
not in a media-only build: `audio::{samples, checked, fit, pcm}` (`Spec`,
`Block`, `AudioSink`, `Collect`, the adapters, PCM packing),
`io::flac::{bits, decode, encode, lpc, rice, sign, reader, writer}`
(`read_flac`, `FlacWriter`), `io::{wav, aiff, id3, mp3, aac, alac, asf}` but for what the AAC
encoder reads (MP3 reads and writes ID3, which no container does here), `converters::audio`; without
it `converters/absent/audio.rs` stands in for the last, with what the
WebAssembly module asks before it encodes samples.
Media only (`any(feature = "media", not(feature = "trimmed"))`), and so
not in an audio-only build: `src/media` but for `options`,
`io::{ebml, matroska, ogg, mpegts, subtitle}`, `io::isobmff::{demux, entry, index,
mux, remux, tags}`, `io::flac::stream` (a FLAC file as packets),
`converters::{media, container}`.

FLAC is in both. The format is `audio`'s in `src/families.rs`, and
`media` lists it under `Family::carries`: a FLAC file is listed and
converted in a build with either. Which pairs it has follows the code:
the codec pairs (`flac` to and from `wav`, `aiff` and `mp3`) come with `audio`,
and the stream copies (`flac` to and from `ogg`, `mkv`, `mp4`, `mov`,
`m4a`, and `flac` into itself with a cut or tags removed) with `media`,
since `io::flac::stream` needs a frame's header and no decoder. So a
media-only build takes the FLAC out of an Ogg or Matroska file and puts
one in, and says of `wav`, `aiff` and `mp3` that they are not in this build
(`wav -> flac`, `flac -> wav` and `wav -> ogg` are refused there).
With both, the planner joins the two sets of pairs by itself (`wav ->
ogg` goes through `flac`), and two modules are gated on both families at
once (`any(all(feature = "audio", feature = "media"), not(feature =
"trimmed"))`), since they need a container's demuxer and an audio
decoder: `converters::m4a`, the pairs from `m4a` to `wav`, `aiff`,
`flac` and `mp3` (the `M4a` arm of `converters::audio`), the sound
decoded by `io::aac` or `io::alac` (and, for Opus and uncompressed
samples, by `converters::decode`), and the pairs into `m4a` (the same
arm's writer, `io::aacenc::m4a`: the AAC encoder's units through the
MP4 muxer); and `converters::decode`, whose pairs
read a container (`ogg`, `opus`, `mkv`, `webm`, `ts`, `mp4`, `mov`,
`3gp`) and write an audio format but M4A, the sound decoded by
`audio::decode`, the streaming decoder the browser's `decodeAudio`
runs, so the two decode a file alike. The decoders are `audio`'s,
compiled without `media` but used by nothing there but `.aac` and
Windows Media files (`io::asf`, the container, is `audio`'s, `io::wma`,
the codec, the `wma` family's: the
pairs from `wma` read through `converters::decoded`, which feeds
`audio::decode` a file for the container pairs too).
With both, the pairs from `m4a` and from those containers into FLAC
stand in for the stream copies of the same names (the registry leaves
the copies out) and hand a FLAC track to the copy, which they look up
in `converters::media`. The stream copy's pairs into `m4a` from `ogg`,
`mkv` and `webm` hand a file whose sound is Vorbis alone, which M4A
cannot hold, to `converters::decode` under the same gate inside
`converters::media`: decoded, and encoded as AAC. The audio pairs into
`m4a` say they copy streams (`Converter::copies_streams`), so that no
copy follows one: an AAC track could go nowhere an M4A file's cannot go
directly.
Tests are: a test of the container suites that decodes
(`tests/container_suite.rs`, the FLAC read back as samples) has that part
under the audio gate inside a file under the media gate, so it runs in
the full and the `audio,media` builds.

What a build without a family says: its formats are not listed
(`sublime formats` ends with the ones left out, the module's `formats()`
leaves them out), naming one by id or extension fails with "'heic' (HEIC
image) is not in this build: it comes with the heic family, and this
build has the images family" (`src/families.rs`), and a missing path
says "in this build". An integration test that needs families starts
with the same gate as an inner attribute (`#![cfg(...)]`); `tests/
families.rs` runs only in builds that leave something out. CI builds and
tests the bundles' sets and each of `audio` and `media` alone (`ci.yml`, job families); `scripts/check-bundles.sh`
builds the browser bundles. Run `cargo clippy --all-targets --features
<set> -- -D warnings` for a set your change touches.

### Leaving Windows Media Audio out

One file carries constants that are not our own: `src/io/wma/tables.rs`,
numbers of the Windows Media Audio bit stream that
`scripts/gen-wma-tables.py` reads out of FFmpeg's `libavcodec/wmadata.h`,
under the LGPL 2.1 or later (NOTICE). The decoder that uses it, the rest of
`src/io/wma`, is written here, and nothing outside that folder uses the
file. The folder is the `wma` family; the container, `src/io/asf`, is
written from Microsoft's specification, holds nothing of FFmpeg's, and is
`audio`'s.

A plain `cargo build`, the full modules and `sublime-audio` have the family.
To build without it, name the others:

    cargo build --release --features data-extra,spreadsheets,documents,iwork,heic,svg,animation,pdf-render,audio,media,game

(for the module, the same with `--manifest-path wasm/Cargo.toml --target
wasm32-unknown-unknown`), and for the `sublime-audio` bundle take `,wma` out
of its line in `scripts/check-bundles.sh`. Such a build does not compile
the folder. It refuses `.wma`, `.asf` and `.wmv` by name ("it comes with the
wma family"), and `decodeAudio` and `probeAudio` describe such a file and
refuse its codec (`src/io/absent/wma.rs`). CI builds and tests that set, so
it keeps working.

## Fidelity contract

- `Lossless`: the output carries everything the input did for every valid input.
- `Conditional(text)`: lossless for some inputs, lossy for others; `text`
  says when. Every actual loss must emit `LossDetected`.
- `Lossy(text)`: always loses something; `text` says what.

The planner prefers lossless edges (cost 1) over conditional (10) over lossy
(100). Ties break on fewer hops, then tier (native, library, external), then
name.

A format whose file can be nothing but pictures on pages as well as what its
category says (`also_pictures`: PDF) is two places to the planner: a hop
between it and an image format takes it as pictures, any other hop as
writing, and a path enters and leaves it the same way. So an image never
reaches a document or table format through PDF, nor the other way round:
the page an image is set on holds no text, and a page of text no image.

A converter whose reader finds no tables says so (`Converter::drops_tables`:
PDF's). A hop from a document format into a data format carries the
document's tables and nothing else, so the planner never puts one after
such a converter, however many document formats lie between. Take the
declaration away when the reader learns tables and the paths come back.

## What to report

People convert Word to Markdown to get the text. A line about fonts on
every file would teach them to read none of the lines, so what a file
loses is one of three things:

1. **A loss** (`context.loss`, exit code 2, `converted-with-loss`): the
   file held words, data or a picture that are not in the output, or
   something said about them that is not: deleted text, a header, hidden
   text, a picture, a filled-in field that is dropped, a comment, the
   formula behind a value, the fact that a sheet or row was hidden. Ask
   whether a reader who had only the output would be missing something
   the author put there. Transparent pixels laid on white are a loss by
   this: what was to show through is gone, and cannot be got back.
2. **A warning** (`context.warning`, no change of status): nothing of that
   is missing, but the reader should know. The thing is there in another
   form or place (an equation as text, a chart as its numbers, a text box
   after the body, several YAML documents as an array), or what went is
   about the content without being it (a highlight, a shape with no text,
   a data validation rule, metadata, a resolution).
3. **Nothing**: what the format has no place for by its nature, in every
   file: fonts, sizes, colours, alignment and page setup into Markdown,
   the scripts and styles of a web page. The declared fidelity says it, and
   the command line prints that with the path; that is the one line.

Then:

- Keep rather than report, where keeping is little work.
- Say each kind once, with its count, never once per occurrence, and say
  nothing when there is none: a header that holds only a page number, an
  empty form field and an icon marked as decoration are none.
- Say what became of the thing, not only that it went, where a reader
  would ask: "12 formulas were saved as their values".
- The declared fidelity names every loss that can be reported.

Documents and spreadsheets share one list of what can be left out,
`Item` in `src/document/left_out.rs`, with the words and the weight of
each, so a thing is called the same whatever the pair. A reader counts
what it meets and the model has no place for (`Document::left_out`, or a
`LeftOut` of its own); `left_out::of` adds what the model holds and the
target does not, from the model alone, so a new writer adds a `Target`
there and a new reader adds nothing; the converter calls
`left_out::report` once. A new pair gets its lines in
`tests/left_out.rs`: a small file with each such thing, and every line
that is said of it.

## Tiers

- `Native`: our parser and writer.
- `Library`: a Rust crate compiled in. Needs a `DEPENDENCIES.md` entry.
- `External`: shells out to an installed program. Only ffmpeg is anticipated.

## Events

Converters emit `Event` values through `Context`. Renderers in `src/cli/render`
turn them into text. JSON field names in `json_lines.rs` are a stable contract
for other programs; change them only with a major version bump.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | success, lossless |
| 1 | error |
| 2 | completed with loss, or `check` found a lossy path |
| 3 | no path |
| 4 | bad usage |

## Development tools

`cargo build --features dev-tools` adds `sublime inspect <package>`, which
dumps an iWork package's object graph with schema-named fields; the release
binary never includes it. The Pages schema and type tables are generated:
`scripts/gen-pages-schema.py` fetches the community proto files into
`temp/iwork-protos/` and writes `src/io/pages/{schema,types}.rs`. Regenerate
rather than edit them.

## Tests

- Unit tests live next to the code.
- `tests/cli.rs` runs the binary as a subprocess.
- Planner tests use fake converters; they never depend on the real registry.
- Round-trip tests must be byte-identical for flat, well-formed inputs.
- Fixtures under `tests/fixtures/` are stored byte-exact; `.gitattributes`
  disables line-ending normalization for them.

## Benchmarks

`bench/` is a standalone crate, run by hand, never in CI. `bench/run.sh
<pair>` generates inputs, runs ours against the reference pipelines, and
prints a table. Each pair has a document in `DOCS/benchmarks/` written like a
methods section; record every run there with the commit hash and machine, and
add a block whenever a `perf:` commit touches a converter or before a release.
See `DOCS/benchmarks/README.md` for the template and `bench/README.md` for the
harness layout.

## Licensing of contributions

By opening a pull request you license your contribution under the Apache
License, Version 2.0, and confirm you have the right to do so. You keep your
copyright. Sublime as a whole is distributed under the AGPL-3.0-or-later
(`LICENSE`, `LICENSING.md`); the permissive inbound license is what lets the
maintainer grant exceptions or other terms for the whole codebase without
asking every contributor again. The pull request template has the line to
confirm.

## Commits

Conventional commits: `feat:`, `fix:`, `docs:`, `ci:`, `test:`, `chore:`.
No trailers. `CHANGELOG.md` and, when relevant, `STATE.md` change in the same
commit as the code.

## Size

Code compiled for every type it meets is most of what can be saved for
nothing (`DOCS/benchmarks/size.md`). So:

- `crate::map::{HashMap, HashSet}`, not the standard library's; `crate::order`
  for a sort that is not in a hot loop; `crate::channel` between threads.
- A large helper used in several places that run once a file (a header, a
  setup, an error) gets `#[inline(never)]`. A hot loop's never does.
- `cargo fmt` first, then `scripts/check-size.sh`. A budget is about 1% over
  the size; raise it in the commit that needs it, and say why.

Size is never cut at the cost of speed: measure (`size.md`, Method).

## Docs

- `DOCS/` is committed project documentation.
- `temp/` is gitignored working space for plans, specs, and notes.
- `DOCS/FORMATS.md` (formats and the map) and `DOCS/CONVERSIONS.md` (every
  converter and path, with what each loses) are generated. CI fails if
  either is stale.
- `DOCS/formats/<name>.md` holds reverse-engineering notes for a format.

## Releasing

0. Dry-run the build matrix first: `gh workflow run release.yml --ref <branch>`,
   and confirm all five targets succeed before tagging.
1. Move the `## [Unreleased]` entries in `CHANGELOG.md` under a new
   `## [x.y.z] - YYYY-MM-DD` heading and leave an empty Unreleased section.
2. Set `version` in `Cargo.toml` and `wasm/Cargo.toml` to `x.y.z`, and refresh the
   lockfiles that record it (`Cargo.lock`, `wasm/Cargo.lock`, `bench/Cargo.lock`).
   Commit as `chore: release x.y.z`.
3. Tag and push: `git tag vx.y.z && git push origin vx.y.z`.
4. The release workflow verifies the tag, builds five targets, and publishes
   a GitHub release with archives, `SHA256SUMS`, and the changelog section.
   The Linux archives are built by `scripts/build-linux.sh` against Ubuntu
   24.04's static glibc, whose source is published beside them
   (`scripts/glibc-terms.sh`; the LGPL asks for it, see `NOTICE`): never
   delete that file from a release that has the Linux archives.
