# Format Roadmap

A working list of every file type Sublime tentatively intends to support,
by category, with what exists today checked off and a priority tier for the
rest. The tier list at the bottom is the reading order. This document is
opinionated and will change; `STATE.md` records what is actually being
built right now.

## v1

Decided 2026-10-08: v1 is the common converters done to a high standard
across documents, PDF, images, and data, not the widest format count.
Niche formats (subtitles, notebooks, ICNS)
wait until after it. GIF came back as animation, to and from APNG and WebP
(`DOCS/formats/gif.md`). SQLite is out of v1 (read since, after
1.8.0). In order:

1. Release the Numbers work (0.29.0), then the Pages reader's memory on
   large tables (2.2 GB on 100,000 rows against the 64 MB goal).
2. Semicolon and pipe delimiters for CSV on the command line.
3. Images in documents to PDF (Word, Pages, Markdown, HTML).
4. HEIC read (done): an HEVC still-image decoder written here, pixel-exact with
   libheif, with grid tiles (iPhone photos are 512 by 512 tiles), 10-bit
   sources, alpha, Exif orientation applied (which also turns phone JPEGs
   upright), and Exif and the colour profile carried to the output.
5. HEIC write (done), native: an intra HEVC encoder with rate-distortion
   decisions, checked by a pair against libheif/x265 and macOS `sips` on
   size at matched quality (SSIM, PSNR) and opened cleanly by Photos. As
   always, the goal is to beat the existing tools. HEVC is covered by
   patent pools; the docs say so.
6. ODT, then EPUB (both done).
7. ODS (done).
8. N64 ROMs between `z64`, `v64`, and `n64` (decided 2026-10-09: in v1;
   done).
9. Wrap-up (done): the registry held as data, and the image pairs built
   only for conversions with an image at one end (a conversion's startup
   memory 2.24 -> 1.95 MB); every benchmark pair re-run; size budgets
   settled; this document current.

v1 shipped as 1.0.0. The other novelty formats wait until after it
(Games and consoles below).

## After v1: audio and video

Decided 2026-10-21: the next cycle is audio and video, with the goal of a
universal converter for them: any file type. ffmpeg itself is mostly the
codecs, and its best encoders are other projects (x264, x265, libvpx,
SVT-AV1, LAME, libopus), so linking it would break zero runtime
dependencies, the size budget, the WebAssembly module, and the release
builds. Instead:

- **Our own code first**, as HEIC was: each codec written here, judged by
  a benchmark pair against ffmpeg and the codec's reference tool. A speed
  tie or a slight miss counts as a win when the binary stays much smaller;
  an encoder is still judged on quality for its size (a bigger file at
  equal quality is a loss, not a tie).
- **ffmpeg as the fallback** in the External tier: an installed `ffmpeg`
  does what we have not written yet (the long tail above all), declared
  lossy where it re-encodes, with a clear message when it is missing. Our
  own route replaces it path by path; the planner prefers Native. A
  download that bundles ffmpeg beside the binary (never linked) is a later
  option if needing it installed proves a barrier.
- **Order**, each step useful alone: the containers (ISO BMFF for MP4,
  MOV, and M4A; EBML for MKV and WebM; RIFF) and remuxing; WAV, AIFF,
  FLAC, and ALAC both ways; MP3, AAC, Vorbis, and Opus decoders; video
  decoders (H.264, then HEVC video on the HEIC decoder, then VP9 and AV1);
  then encoders one at a time (FLAC; Opus or AAC; H.264, HEVC video, AV1).
- **Patents**: H.264, HEVC, and AAC are covered by patent pools, decoders
  included, as HEIC's docs already say; VP9, AV1, Opus, FLAC, and Vorbis
  are royalty-free.

## How to read this

- **Status.** `[x]` shipped, `[~]` partly shipped (one direction, or a
  subset), `[ ]` planned.
- **Tier.** A mix of value, difficulty, and novelty, not any one of them:
  - **S** — do next. Very valuable, or the flagship that makes people talk.
  - **A** — high value for moderate effort, or easy and useful.
  - **B** — useful and reasonable, or novel and easy.
  - **C** — niche, or hard for the value it returns; still wanted.
  - **D** — someday. Very hard, very niche, or better left to an external
    tool behind the External tier.
- **Effort.** Rough size of the format code, assuming zero dependencies:
  `S` a day, `M` a week, `L` a month, `XL` a project.
- **Directions.** Which conversions are meant, and their fidelity. A
  format listed without a partner is read into or written from a common
  model (events for documents, rows for tables, pixels for images, samples
  for audio) and so reaches every other format in its category.

Fidelity follows `CONTRIBUTING.md`: lossless, conditional (lossless for
inputs of a certain shape), or lossy, always declared and always shown.

## Keystones

Zero runtime dependencies means every codec and container is our own code.
A handful of building blocks unlock whole rows of the tables below, so they
are priorities in their own right and are listed here rather than as
formats.

| Keystone | Unlocks | Effort |
|---|---|---|
| Inflate and deflate (zlib, gzip, zip) | ZIP, gzip, PNG, DOCX, XLSX, PPTX, ODT, EPUB, KMZ, WOFF, NPZ, JAR, Minecraft region, many game archives | M (inflate shipped) |
| XML parser and writer (streaming) | DOCX, ODT, SVG, KML, GPX, plist, FB2, X3D, TTML, RSS, XLSX, 3MF, DAE | M |
| ZIP container | Everything that is "a zip of XML": Office, OpenDocument, EPUB, KMZ, ORA, 3MF, Krita | S (reader and stored writer shipped) |
| Protobuf wire decoder, Snappy | Pages, Numbers, Keynote (IWA), OSM PBF | M (shipped; Snappy decode only) |
| PNG codec | The image hub: every image format converts through pixels and out to PNG first | M (on top of inflate) |
| JPEG baseline codec | Photos in and out; JPEG in DOCX and PDF; camera raw previews | L |
| Compound File Binary (OLE2) | Legacy `.doc`, `.xls`, `.ppt`, Outlook `.msg` | M |
| RIFF and ISO base media containers | WAV, AVI, WebP; MP4, MOV, M4A, HEIF boxes | S each |
| EBML | MKV, WebM | S |
| ASN.1 DER | Certificates, keys, PKCS structures | M |
| LZMA and bzip2 decoders | XZ, 7z, TAR.XZ, TAR.BZ2, CHD | M each |
| Zstandard decoder | `.zst`, Arrow, Parquet with zstd | M |
| CFB-free PDF object model | PDF text extraction and PDF writing | L |
| TrueType table reader | Fonts, PDF embedding, SVG glyph export | M |

## Data

| Format | Extensions | Status | Tier | Effort | Directions and notes |
|---|---|---|---|---|---|
| CSV | csv | [x] | — | — | Shipped: CSV <-> JSON. |
| JSON | json | [x] | — | — | Shipped. Hub for all data formats. |
| TSV and delimited variants | tsv, psv | [x] | A | S | TSV shipped (0.15.0); semicolon and pipe CSV read by detection and written with `--delimiter` (`formats/csv.md`). |
| JSON Lines | jsonl, ndjson | [x] | — | — | Shipped (0.15.0): to and from JSON, CSV, and TSV, all streamed. |
| YAML | yaml, yml | [x] | — | — | Shipped both ways (0.12.0): YAML 1.2 core schema, anchors, merge keys, multi-document, through the value hub. Notes in `formats/yaml.md`. |
| TOML | toml | [x] | — | — | Shipped both ways (0.11.0): TOML <-> JSON through the value hub. Notes in `formats/toml.md`. |
| XML | xml | [x] | — | — | Shipped both ways (0.13.0): XML <-> JSON under the xmltodict mapping, declared conditional. Notes in `formats/xml.md`. |
| INI | ini, cfg, conf | [x] | — | — | Shipped both ways: INI <-> JSON through the value hub. Notes in `formats/ini.md`. |
| Java properties | properties | [ ] | B | S | Escapes and continuations; properties <-> JSON. |
| .env | env | [ ] | B | S | Shell-quoted key values. |
| JSON5, HJSON | json5, hjson | [ ] | B | S | Comments and trailing commas; one-way to JSON, or JSON pretty variants out. |
| MessagePack | msgpack, mpk | [x] | — | — | Shipped both ways: MessagePack <-> JSON through the value hub, every type, timestamps and extensions. Notes in `formats/msgpack.md`. |
| CBOR | cbor | [x] | — | — | Shipped both ways: CBOR <-> JSON and MessagePack through the value hub, RFC 8949. Notes in `formats/cbor.md`. |
| BSON | bson | [ ] | B | S | MongoDB dumps; BSON <-> JSON with extended JSON for dates and ids. |
| UBJSON, Smile | ubj | [ ] | D | S | Rare. |
| Apple plist | plist, bplist (XML and binary) | [x] | — | — | Shipped both ways: <-> JSON, MessagePack, and CBOR, XML and `bplist00`. Notes in `formats/plist.md`. |
| SQLite | sqlite, sqlite3, db, db3 | [x] | — | — | Read: the file format directly, with its write-ahead log; tables to CSV, TSV, JSON, JSON Lines, Excel, ODS, Numbers, and Markdown, a file per table or a chosen one. Notes in `formats/sqlite.md`. Writing SQLite from CSV is a second, harder step (B). |
| dBase | dbf | [ ] | B | S | Ancient, still everywhere (shapefiles, legacy exports). DBF <-> CSV. |
| Excel workbook | xlsx | [x] | S | M | Shipped (0.16.0 to 0.28.0): every sheet, typed cells with number formats, merged cells, to and from every row format and Numbers. Notes in `formats/xlsx.md`. |
| Excel legacy | xls | [ ] | C | L | BIFF8 over OLE2. Read only. |
| OpenDocument spreadsheet | ods | [x] | A | M | Shipped (0.32.0): every sheet both ways, cells as LibreOffice shows them, number formats to and from Excel and Numbers, merged cells. Notes in `formats/ods.md`. |
| Apple Numbers | numbers | [x] | A | L | Shipped both ways (0.27.0 to 0.29.0): cells as Numbers shows them, pivot and categorised tables, merges, and a writer with formats and merges from Excel. Notes in `formats/numbers.md`. |
| Parquet | parquet | [ ] | A | L | Thrift-compact metadata, plain and dictionary encodings, snappy and zstd. Read to CSV/JSON first; write later. High value for data people. |
| Apache Arrow IPC / Feather | arrow, feather | [ ] | B | M | Flatbuffers metadata plus raw buffers. Read first. |
| Avro | avro | [ ] | B | M | Schema in the container; deflate or snappy blocks. |
| ORC | orc | [ ] | D | L | Rare outside Hadoop. |
| NumPy | npy, npz | [x] | A | S | Shipped: every numeric, boolean, string and record dtype to CSV, TSV, JSON and the spreadsheets, `npz` arrays as sheets, numeric tables to `npy`. Notes in `formats/npy.md`. |
| MATLAB | mat | [ ] | B | M | v5 format is documented; v7.3 is HDF5 (see below). |
| HDF5 | h5, hdf5 | [ ] | C | XL | Huge spec; a reader for the common subset (contiguous and chunked datasets, gzip filter) is feasible. |
| NetCDF | nc | [ ] | C | M | Classic format is small; NetCDF-4 is HDF5. |
| R data | rds, RData | [ ] | B | M | gzip plus XDR serialization; data frames to CSV. |
| SPSS, Stata, SAS | sav, dta, sas7bdat | [ ] | C | M each | Statistical files; DTA is documented and simple, SAV moderate, SAS7BDAT reverse-engineered. |
| Protocol Buffers text and binary | pb, txtpb | [ ] | C | M | Binary without a schema decodes to a generic tree (wire types only); with a `.proto` it is a compiler project. |
| ASN.1 DER, PEM | der, pem, crt, cer | [ ] | A | M | PEM <-> DER is base64 with armor (trivial). DER to JSON (a readable dump of a certificate) needs the ASN.1 keystone. No cryptography. |
| JWK, JWT | jwk, jwt | [ ] | B | S | Decode to JSON; no signing or verification. |
| BibTeX, RIS, EndNote | bib, ris, enw | [ ] | B | S | Citation formats; academics convert these constantly. To and from JSON and each other. |
| vCard | vcf | [x] | A | S | Shipped: 2.1, 3.0 and 4.0 to and from JSON (nothing lost) and CSV. Notes in `formats/vcf.md`. |
| iCalendar | ics | [x] | A | S | Shipped: events, to-dos, time zones and alarms to and from JSON (nothing lost) and CSV; a table makes a bulk import. Notes in `formats/ics.md`. |
| Chess PGN and FEN | pgn | [ ] | B | S | Games to JSON; novelty with a real audience. |
| GraphQL, OpenAPI | graphql, yaml | [ ] | D | — | Schema languages, not data; out of scope unless as YAML/JSON. |

## Document

| Format | Extensions | Status | Tier | Effort | Directions and notes |
|---|---|---|---|---|---|
| Markdown | md, markdown | [x] | — | — | Shipped: CommonMark plus GFM, event stream, and a writer back to Markdown. Hub for text documents. |
| HTML | html, htm | [x] | — | — | Shipped both ways: written from the event stream, and read into it by a tag-soup-tolerant reader (0.10.0): HTML -> Markdown, text, Markdown JSON, Word. Notes in `formats/html.md`. |
| Plain text | txt | [x] | — | — | Shipped both ways: text out of every document path, and text in as paragraphs (0.10.0): text -> Markdown, HTML, Word. |
| Markdown as JSON | markdown-json | [x] | — | — | Shipped both ways: the event stream as JSON, lossless round trip. |
| Apple Pages | pages | [x] | S | XL | Package reader, lossless `pages-json`, document reader, Word writer, and Markdown, HTML, and text paths shipped (0.6.0); Word <-> Pages mapped both ways and checked in Pages itself, matching or beating Apple's own import and export (0.25.0); the remaining gaps are listed in `formats/pages.md`. The flagship. ZIP of Snappy-framed protobuf (IWA); schemas are reverse-engineered and published. Pages -> DOCX and Pages -> Markdown/HTML. Nobody outside Apple does this well, and Pages files are shared constantly. Notes will live in `formats/pages.md`. |
| Apple Keynote | key | [ ] | B | L | Same keystone as Pages; to PPTX or a Markdown outline. |
| Word | docx | [x] | S | L | ZIP plus XML (WordprocessingML). Read into the document model and written from it, so it reaches every document format both ways (0.8.0 to 0.26.0). Notes in `formats/docx.md`. |
| Word legacy | doc | [ ] | C | L | Word 97 binary over OLE2; text and basic formatting extraction only. |
| Rich Text Format | rtf | [x] | A | M | Both ways, to and from every document format (`DOCS/formats/rtf.md`): Word-level fidelity, checked against LibreOffice, the macOS text system, and Apple's `textutil` (`scripts/rtf-check`). |
| OpenDocument text | odt | [x] | A | M | Both ways, to and from every document format (`DOCS/formats/odt.md`): Word-level fidelity with embedded fonts, checked against LibreOffice and pandoc (`scripts/odt-check`). |
| PDF | pdf | [~] | S | XL | Images to PDF and a page's image back, merged, shipped 0.23.0; text out as plain text, Markdown, HTML, and Word shipped 0.24.0; documents in (PDF from Markdown, HTML, text, Word, and Pages, in the standard fonts with the machine's fonts embedded for other scripts) shipped 0.25.0 (`DOCS/formats/pdf.md`). A flagship, required both ways for 1.0: images in written PDFs and complex-script shaping remain. Two different jobs. Writing PDF from Markdown/HTML/DOCX (layout engine, fonts, images) is the most requested output of any converter. Reading PDF for text extraction is moderate; full PDF -> DOCX is a research project and stays lossy. |
| EPUB | epub | [x] | A | M | Both ways, to and from every document format (`DOCS/formats/epub.md`): EPUB 3 books that pass epubcheck, read with their notes, pictures, and cover, checked against pandoc (`scripts/epub-check`). |
| Kindle MOBI, AZW3 | mobi, azw3 | [ ] | B | M | PalmDOC and HUFF/CDIC compression, documented by the community; read to HTML/EPUB. Writing MOBI is dead technology; AZW3 (KF8) write is possible. |
| FictionBook | fb2 | [ ] | B | S | XML; popular in Eastern Europe. |
| DjVu | djvu | [ ] | D | XL | Custom wavelet and JB2 codecs. |
| CHM | chm | [ ] | D | L | LZX compression plus ITSS container. |
| reStructuredText | rst | [ ] | A | M | Python world's Markdown; rst <-> Markdown through the events. |
| AsciiDoc | adoc | [ ] | A | M | Technical writing; a real grammar, larger than Markdown. |
| Org-mode | org | [ ] | B | M | Emacs; devoted users. |
| Textile, Creole, MediaWiki | textile, wiki | [ ] | C | M | Wiki markups; MediaWiki -> Markdown has real demand for migrations. |
| LaTeX | tex | [ ] | B | M | Markdown -> LaTeX out is easy and valuable; LaTeX in is a subset (sections, lists, emphasis, math passthrough). |
| troff / man pages | 1, man, roff | [ ] | B | S | Markdown -> man is small and a delight for CLI authors. |
| Jupyter notebook | ipynb | [ ] | A | S | JSON; to Markdown (cells and outputs), to plain script, and back. |
| R Markdown, Quarto | Rmd, qmd | [ ] | B | S | Markdown with fenced metadata. |
| WordPerfect | wpd | [ ] | D | L | Obscure and binary; skip unless asked. |
| Apple TextEdit RTFD | rtfd | [ ] | C | S | RTF plus attachments in a bundle. |
| Email | eml, mbox | [ ] | A | S | RFC 5322 parsing; EML <-> MBOX, and to Markdown/HTML/JSON. |
| Outlook message | msg | [ ] | B | M | OLE2 keystone; to EML. |
| Subtitles | srt, vtt, ass, ssa, sbv, ttml, lrc | [~] | A | S | Shipped: SRT and VTT both ways, ASS and SSA read for text, times, bold, italic, underline and colour, and all of them out of and into videos (`DOCS/formats/subtitles.md`). Open: TTML, SBV, LRC, writing ASS. |

## Image

The image hub is a pixel buffer plus metadata. Every decoder lands there;
every encoder leaves from there. PNG is the first target because it is
lossless and universal.

| Format | Extensions | Status | Tier | Effort | Directions and notes |
|---|---|---|---|---|---|
| PNG | png | [x] | S | M | Keystone. Shipped 0.19.0 (`DOCS/formats/png.md`): every depth, color type, palette, transparency, and interlace read; 8-bit written. |
| APNG | apng | [x] | A | S | Animated PNG both ways, a frame at a time (`DOCS/formats/gif.md`, APNG). |
| JPEG | jpg, jpeg | [x] | S | L | Shipped 0.20.0 (`DOCS/formats/jpeg.md`): baseline and progressive decode bit-exact with libjpeg-turbo, baseline encode with `--quality`. Exif is reported, not carried. CMYK, 12-bit, arithmetic, and lossless are not read. |
| GIF | gif | [x] | A | S | Animated, both ways, a frame at a time (`DOCS/formats/gif.md`): every disposal, palettes chosen a frame with dithering, `--quality`. |
| BMP | bmp | [x] | A | S | Shipped 0.19.0 (`DOCS/formats/bmp.md`): 1 to 32 bits with masks read; 24-bit and 32-bit with alpha written. RLE is refused. |
| TIFF | tif, tiff | [x] | A | M | Shipped 0.22.0 (`DOCS/formats/tiff.md`): the first page read in the common layouts, deflate strips written. Also the base of DNG and GeoTIFF. |
| WebP | webp | [x] | S | L | Shipped 0.21.0 (`DOCS/formats/webp.md`): lossless and lossy decode bit-exact with libwebp, lossless encode; animations both ways, written lossless. Lossy encode is not written. |
| HEIC | heic, heif | [x] | S | XL | v1, native both ways: an HEVC still-image decoder and an intra encoder written here, ISO base media boxes, grid tiles, 10-bit, alpha, orientation, Exif and colour profile carried (see v1 above). |
| AVIF, JPEG XL | avif, jxl | [ ] | D | XL | AV1 and JXL codecs; AVIF reuses HEIC's boxes. |
| Netpbm | ppm, pgm, pbm, pam | [x] | A | S | Shipped 0.22.0 (`DOCS/formats/netpbm.md`): every form read, each kind written. |
| QOI | qoi | [x] | B | S | Shipped 0.22.0 (`DOCS/formats/qoi.md`): both ways, streaming, `qoi.h`'s bytes. |
| farbfeld | ff | [ ] | B | S | Tiny format. |
| TGA | tga | [x] | B | S | Shipped 0.22.0 (`DOCS/formats/tga.md`): every common layout read, RLE written. |
| PCX | pcx | [ ] | C | S | DOS-era; RLE. |
| ICO, CUR | ico, cur | [x] | A | S | Shipped 0.22.0 (`DOCS/formats/ico.md`): the largest entry read, icons written with the standard sizes. |
| ICNS | icns | [ ] | A | S | Apple's icon container (PNG and JPEG 2000 inside). |
| SVG | svg | [x] | B | XL | Merged (`DOCS/formats/svg.md`): our own renderer, to every image format, with text, filters, masks and patterns, drawn at the size asked for. Not yet: vertical text, colour fonts, contextual shaping (Indic). Written by tracing a picture (`src/trace`): logos, icons, line art; not yet gradients. `src/draw` is the rasteriser a PDF page renderer will use. |
| PSD | psd | [ ] | B | M | Composite image extraction is straightforward; layers to PNGs is a step more. |
| GIMP XCF | xcf | [ ] | C | M | Layers and tiles; composite export. |
| OpenRaster, Krita | ora, kra | [ ] | C | S | ZIP of PNGs plus XML. |
| Aseprite | ase, aseprite | [ ] | B | M | Documented, popular with pixel artists; frames to PNG/GIF. |
| Camera raw | dng, cr2, nef, arw | [ ] | C | XL | DNG is TIFF plus demosaicing; vendor formats are reverse-engineered. Embedded JPEG preview extraction is S and worth doing early. |
| DDS, KTX, KTX2 | dds, ktx | [ ] | B | M | Texture containers; BC1 to BC7 decode, plain formats. Game modding audience. |
| Amiga IFF ILBM | iff, lbm | [ ] | C | S | Bitplanes and HAM modes; retro charm. |
| Mac PICT, MacPaint | pict, pntg | [ ] | D | M | Obscure. |
| Sun raster, SGI RGB, XPM, XBM | ras, sgi, xpm, xbm | [ ] | C | S | Simple legacy formats; cheap once the hub exists. |
| Exif and XMP metadata | — | [ ] | A | S | Not a format: read metadata to JSON, strip or carry it across conversions. |

## Audio

The audio hub is PCM samples plus channel layout and rate. Encoders for
lossy codecs are the hardest code in this document; decoders are tractable.
The plan for the cycle is under After v1, above; the External entries
below are what ffmpeg covers until our own code replaces it.

| Format | Extensions | Status | Tier | Effort | Directions and notes |
|---|---|---|---|---|---|
| WAV | wav | [x] | S | S | RIFF keystone; PCM, float, extensible, RF64. The hub's file form. Both ways. |
| AIFF, AIFF-C | aiff, aif, aifc | [x] | A | S | Apple's WAV. Both ways; compressed AIFF-C is not read. |
| AU, VOC, CAF | au, voc, caf | [ ] | C | S | Simple containers. |
| FLAC | flac | [x] | A | M | Our own decoder and encoder, lossless both ways (`DOCS/benchmarks/wav-flac.md`). Ogg FLAC holds the same frames and converts to and from a FLAC file without decoding. |
| MP3 | mp3 | [x] | A | L | Our own Layer III decoder and encoder (MPEG-1, 2 and 2.5), both ways with WAV, AIFF and FLAC; variable bitrate by quality, constant by bitrate (`DOCS/benchmarks/wav-mp3.md`: level with LAME at `-V5` on our score, behind it above). Layer I and II are not read; no resampling. |
| Ogg Vorbis | ogg, oga | [~] | B | L | The container is read and written and its streams (Vorbis, Opus, FLAC) copied to and from Matroska, WebM and FLAC files (`DOCS/formats/ogg.md`). Decoder feasible; encoder XL. |
| Opus | opus | [~] | C | XL | Opus files are read, written and cut to the sample without decoding; the codec itself is External. |
| AAC, M4A, ALAC | aac, m4a | [~] | C | XL | M4A is read and written as a container (`DOCS/formats/mp4.md`): its tracks are copied, tagged, cut, and taken out of a video, whatever their codec. Decoding is not there: ALAC decode is M and documented; AAC is External. |
| WMA | wma, asf, wmv | [~] | C | L | Windows Media Audio 1 and 2, the codec of nearly every `.wma` file, decoded by our own decoder, and the sound of ASF and WMV files (`DOCS/formats/wma.md`). Read only. Professional, Lossless and Voice, and protected files, are refused by name. |
| WavPack, APE, TTA | wv, ape, tta | [ ] | D | L | Niche lossless codecs. |
| MIDI | mid, midi | [ ] | A | S | To JSON/CSV (events) and back is trivial and useful. MIDI -> WAV needs a synthesizer: a small general-MIDI sine or wavetable renderer is B and fun. |
| Tracker modules | mod, xm, s3m, it | [ ] | B | M | Rendering modules to WAV is a well-trodden path and a genuine novelty. MOD is S. |
| Chiptune | sid, nsf, spc, gbs, vgm | [ ] | C | L each | Rendering means emulating a sound chip (SID 6581, 2A03, SPC700, Game Boy APU, YM2612). VGM is a register log and the easiest (M). Great novelty, real effort. |
| N64 audio | aifc (VADPCM) | [ ] | B | M | VADPCM decode to AIFF/WAV; the codebook format is documented by the decompilation community. |
| Speech and telephony | gsm, amr | [ ] | D | L | Skip. |

## Video and subtitles

Our own codecs, with ffmpeg in the External tier for what is not written
yet (After v1, above). Containers are native from the start.

| Format | Extensions | Status | Tier | Effort | Directions and notes |
|---|---|---|---|---|---|
| Remuxing | mp4, mov, m4a, 3gp, mkv, webm, avi | [~] | B | L | Move streams between containers without decoding. Shipped: MP4, MOV and M4A both ways and 3GP read, with mute, the audio alone, metadata removed, rotation, cuts at key frames, fast start and fragments (`DOCS/formats/mp4.md`, `DOCS/benchmarks/mp4-remux.md`); MKV, WebM, Ogg, Opus and FLAC files among themselves and MPEG-TS into MKV (`DOCS/formats/streaming.md`); and between the two families: MKV, WebM, Ogg, Opus, FLAC and MPEG-TS into MP4, MOV and M4A, and MP4, MOV, M4A into MKV, WebM, Ogg, Opus and FLAC, with one set of options (`DOCS/formats/media.md`). Open: a cut and a fast-start index when writing MP4 from the other family, chapters and rotation across the families, the two models in `src/media` folded into one, and a browser `remux` for Matroska sources. RIFF (AVI) after. |
| Transcoding | any | [ ] | B | S (plumbing) | External tier around ffmpeg with fidelity declared lossy; the framework already anticipates it. |
| Animated GIF <-> video | gif | [ ] | C | — | Through External once transcoding exists; GIF <-> APNG/WebP animation is native (`DOCS/formats/gif.md`). |
| Subtitles | see Document | [~] | A | — | Listed under Document. |

## Archive and compression

| Format | Extensions | Status | Tier | Effort | Directions and notes |
|---|---|---|---|---|---|
| ZIP | zip | [ ] | S | M | Keystone. Deflate and store; zip64; also unlocks every Office format. Conversions: ZIP <-> TAR, ZIP <-> directory. |
| gzip, zlib | gz | [ ] | S | S | On top of inflate/deflate. |
| TAR | tar | [ ] | A | S | ustar and pax headers. |
| bzip2 | bz2 | [ ] | B | M | Decoder M, encoder M. |
| XZ, LZMA | xz, lzma | [ ] | B | M | Decoder M; encoder L. |
| Zstandard | zst | [ ] | B | M | Decoder M; encoder L. Also needed for modern Parquet and Arrow. |
| 7z | 7z | [ ] | C | L | LZMA plus a container with many options. |
| RAR | rar | [ ] | D | XL | Proprietary; read only via the published unrar source, which is not license-compatible with reimplementation freedom. Skip. |
| cpio, ar | cpio, a, deb | [ ] | C | S | `.deb` is `ar` of tarballs; easy once TAR exists. |
| ISO 9660 | iso | [ ] | B | M | Read and write; Joliet and Rock Ridge. |
| CAB | cab | [ ] | C | M | MSZIP is deflate; LZX is more. |
| LHA, ARJ, ZOO | lzh, arj, zoo | [ ] | D | M | Retro; only if the retro computing category takes off. |
| StuffIt | sit, sitx | [ ] | D | L | Reverse-engineered, obscure. |

## Fonts

| Format | Extensions | Status | Tier | Effort | Directions and notes |
|---|---|---|---|---|---|
| TrueType, OpenType | ttf, otf, ttc | [ ] | A | M | Table reader keystone. TTF <-> OTF is mostly relabeling; TTC split and join. |
| WOFF | woff | [ ] | A | S | TTF <-> WOFF is deflate plus a header. Web developers do this daily. |
| WOFF2 | woff2 | [ ] | B | L | Needs a Brotli decoder (and encoder for the reverse). |
| Type 1 | pfb, pfa | [ ] | C | S | PFB <-> PFA is trivial; Type 1 -> OTF is M. |
| Bitmap fonts | bdf, pcf, fon | [ ] | C | S | BDF <-> PCF, and to PNG sheets. |
| Glyphs to SVG | — | [ ] | B | M | Export outlines as SVG paths; fun and useful for designers. |

## 3D and models

| Format | Extensions | Status | Tier | Effort | Directions and notes |
|---|---|---|---|---|---|
| STL | stl | [ ] | A | S | ASCII <-> binary is trivial and constantly needed by 3D-printing users. |
| OBJ | obj, mtl | [ ] | A | S | Text; the hub for meshes. |
| PLY | ply | [ ] | B | S | ASCII and binary. |
| glTF, GLB | gltf, glb | [ ] | A | M | JSON <-> binary packing is S; mesh conversion to and from OBJ is M. The modern standard. |
| 3MF, AMF | 3mf, amf | [ ] | B | S | ZIP plus XML, and XML; printing formats. |
| OFF, X3D, VRML | off, x3d, wrl | [ ] | C | S | Academic and legacy. |
| COLLADA | dae | [ ] | C | M | XML; big schema. |
| FBX | fbx | [ ] | D | L | Proprietary binary; reverse-engineered. Skip for now. |
| Quake models | mdl, md2, md3 | [ ] | B | S | Documented, small, and a joy: MD2 -> OBJ/glTF. |
| Source engine SMD | smd | [ ] | C | S | Text format; note the extension clash with Sega SMD (detection by content). |
| Minecraft schematics | schematic, litematic, nbt | [ ] | B | S | NBT keystone (see Games). |

## Geospatial

| Format | Extensions | Status | Tier | Effort | Directions and notes |
|---|---|---|---|---|---|
| GeoJSON | geojson | [ ] | A | S | JSON; the hub. |
| GPX | gpx | [ ] | A | S | XML; tracks and waypoints; GPX <-> GeoJSON <-> CSV/KML. Runners and hikers convert these all the time. |
| KML, KMZ | kml, kmz | [ ] | A | S | XML (KMZ is ZIP). |
| Shapefile | shp, shx, dbf | [ ] | B | M | Multi-file; DBF keystone. To GeoJSON. |
| WKT, WKB | wkt, wkb | [ ] | B | S | Geometry text and binary. |
| TopoJSON | topojson | [ ] | C | M | Topology encoding; to GeoJSON. |
| OSM XML, PBF | osm, pbf | [ ] | C | M | Protobuf keystone; huge files, streaming. |
| GeoTIFF | tif | [ ] | C | M | TIFF plus tags; to PNG with a sidecar. |

## Scientific and medical

| Format | Extensions | Status | Tier | Effort | Directions and notes |
|---|---|---|---|---|---|
| FASTA, FASTQ | fasta, fa, fastq | [ ] | A | S | Bio text formats; to CSV/JSON, FASTQ -> FASTA. Huge audience. |
| GenBank, GFF, BED, VCF | gb, gff, bed, vcf | [ ] | B | S | Note the `vcf` clash with vCard: detect by content. |
| SAM, BAM | sam, bam | [ ] | C | M | BAM is BGZF (gzip blocks). |
| PDB, mmCIF | pdb, cif | [ ] | B | S | Protein structures; to JSON/CSV. |
| FITS | fits | [ ] | B | M | Astronomy: headers to JSON, image HDUs to PNG. Novel and real. |
| DICOM | dcm | [ ] | A | M | Medical images: tags to JSON, pixel data to PNG. High value, well documented. |
| NIfTI | nii | [ ] | C | S | Neuroimaging volumes; slices to PNG. |
| EDF, BDF | edf | [ ] | C | S | EEG signals; to CSV. |
| Intel HEX, S-record | hex, srec | [ ] | A | S | Firmware images <-> raw binary; embedded developers need this weekly and reach for `objcopy`. |
| ELF, PE, Mach-O | elf, exe, dylib | [ ] | D | — | Not conversions; out of scope beyond a header dump. |

## Games and consoles

Where the fun lives. Most of these are tiny, documented by preservation
communities, and have no good cross-platform tool.

| Format | Extensions | Status | Tier | Effort | Directions and notes |
|---|---|---|---|---|---|
| N64 ROM byte order | z64, v64, n64 | [x] | A | S | Shipped (0.33.0): each order to the other two, lossless, the real order read from the header rather than the extension. Notes in `formats/n64.md`. |
| N64 saves | eep, sra, fla, mpk, srm | [ ] | A | S | EEPROM, SRAM, FlashRAM, Controller Pak; `srm` is the RetroArch bundle of all four. SRAM and FlashRAM differ by 32-bit byte swap between PC and Wii emulators. Small, lossless, and a perennial forum question. |
| N64 textures | — | [ ] | C | M | CI4/CI8/RGBA16/IA formats to PNG given dimensions and palette; needs a ROM-hacking style interface. |
| N64 audio | aifc | [ ] | B | M | See Audio (VADPCM). |
| N64 models | — | [ ] | D | L | Display lists (F3DEX); a romhacking project, not a converter. |
| SNES ROM header | smc, sfc | [ ] | A | S | `smc` often carries a 512-byte copier header; `sfc` is clean. Detect by size mod 1024 and header bytes; strip or add. |
| Sega Genesis ROM | smd, bin, md, gen | [ ] | A | S | `smd` is interleaved in 16 KB blocks (even bytes then odd bytes); `bin` is linear. De-interleave and interleave. |
| NES ROM headers | nes, unf | [ ] | B | S | iNES, NES 2.0, and UNIF; header fix-ups and conversion. |
| Game Boy, GBA saves | sav, srm, sgm | [ ] | B | S | Size padding and emulator wrapper differences. |
| Save state formats | st, pj, etc. | [ ] | D | — | Emulator-internal and unstable; skip. |
| PlayStation disc images | bin/cue, iso, ecm, chd | [ ] | B | M | ECM <-> BIN (error-code stripping) is S and classic; BIN/CUE <-> ISO for single-track data discs is S; CHD needs zlib and LZMA (M). |
| Minecraft NBT | nbt, dat, mca | [ ] | A | S | NBT <-> JSON is easy and hugely popular (SNBT too); region files need inflate. |
| Doom WAD | wad | [ ] | B | S | Lumps out (graphics to PNG with palette, sounds to WAV, music MUS -> MIDI); a much-loved format with a simple layout. |
| Quake PAK, PK3 | pak, pk3 | [ ] | B | S | PAK is a trivial archive; PK3 is ZIP. |
| PICO-8 cartridge | p8, p8.png | [ ] | B | S | Cart data steganographically stored in a PNG; extract Lua and assets, and rebuild. Pure novelty, small, delightful. |
| Amiga, C64, Spectrum, Atari, Apple II images | adf, d64, t64, prg, tap, tzx, atr, dsk, woz | [ ] | C | S–M | Disk and tape images; T64 -> PRG and TAP <-> TZX are S; filesystem extraction (ADF, D64, DSK) is M each. A coherent retro computing set has real preservation-community appeal. |
| Pokémon saves | sav | [ ] | D | M | Checksums and generation-specific layouts; fan tools cover it. |

## Notebooks, config, and everything else

| Format | Extensions | Status | Tier | Effort | Directions and notes |
|---|---|---|---|---|---|
| Base64, hex, uuencode | — | [ ] | B | S | Encodings as pseudo-formats: `--to base64`. Cheap and used. |
| Hex dump | hex, txt | [ ] | C | S | Binary to and from `xxd` style dumps. |
| Diagrams (DOT, Mermaid, PlantUML) | dot, mmd, puml | [ ] | D | XL | Rendering needs a layout engine. Text-to-text between them is C. |
| Mind maps, outlines | opml, mm | [ ] | C | S | OPML <-> Markdown outlines; FreeMind XML. |
| Feeds | rss, atom | [ ] | B | S | XML to JSON/Markdown. |
| Log formats | syslog, clf, json | [ ] | C | S | To CSV/JSON; open-ended. |
| Spreadsheets to Markdown tables | — | [x] | — | — | Shipped (0.17.0): rows from CSV, TSV, Excel, Numbers, and ODS become Markdown tables, and a document's tables come back as rows. |

## Tier list

The board. Within a tier the order is loose. Shipped formats are not
listed.

| Tier | Formats |
|---|---|
| **S** | WAV · ZIP and gzip (keystones) · Video remuxing (the audio and video cycle) |
| **A** | INI · MessagePack and CBOR · plist · Parquet read · NumPy · PEM/DER · vCard and iCalendar · reStructuredText · AsciiDoc · Jupyter · Email (EML, MBOX) · Subtitles (SRT, VTT, ASS, TTML) · ICNS · Exif and XMP · AIFF · FLAC · MP3 decode · MIDI · TAR · TrueType/OpenType · WOFF · STL · OBJ · glTF · GeoJSON · GPX · KML · FASTA/FASTQ · DICOM · Intel HEX and S-record · N64 saves · SNES headers · Genesis SMD/BIN · Minecraft NBT |
| **B** | Java properties · .env · JSON5 · BSON · dBase · Arrow · Avro · MATLAB · R data · JWK/JWT · BibTeX/RIS · PGN · Keynote · MOBI/AZW3 · FictionBook · Org-mode · LaTeX · man pages · R Markdown · Outlook MSG · Lossy WebP output · farbfeld · PSD · Aseprite · DDS/KTX · Ogg Vorbis decode · Tracker modules · N64 audio · Transcoding via External · bzip2 · XZ · Zstandard · ISO 9660 · WOFF2 · Glyphs to SVG · PLY · 3MF/AMF · Quake models · Minecraft schematics · Shapefile · WKT/WKB · GenBank/GFF/BED/VCF · PDB · FITS · NES headers · Game Boy saves · PlayStation images · Doom WAD · Quake PAK · PICO-8 · Base64 and hex · Feeds |
| **C** | XLS · HDF5 · NetCDF · SPSS/Stata/SAS · Protobuf generic · Word `.doc` · Textile/MediaWiki · RTFD · PCX · XCF · ORA/Krita · Camera raw · IFF ILBM · legacy rasters · AU/VOC/CAF · Opus, AAC, ALAC · Chiptune (SID, NSF, SPC, GBS, VGM) · Animated GIF via External · 7z · cpio/ar/deb · CAB · Type 1 fonts · Bitmap fonts · OFF/X3D/VRML · COLLADA · Source SMD · TopoJSON · OSM · GeoTIFF · SAM/BAM · NIfTI · EDF · N64 textures · Retro disk images · Hex dumps · OPML · Log formats · Diagram text-to-text |
| **D** | UBJSON · ORC · GraphQL/OpenAPI · DjVu · CHM · WordPerfect · AVIF/JXL · PICT · WavPack/APE · Speech codecs · RAR · LHA/ARJ/ZOO · StuffIt · FBX · ELF/PE · Save states · Pokémon saves · N64 models · Diagram rendering |

## Sequencing notes

- Keystones first, in the order that unlocks the most: inflate/deflate and
  ZIP, then XML, then PNG. Those three make XLSX, DOCX, ODT, EPUB, KMZ, and
  every image path possible. Protobuf and Snappy come with Pages.
- Games and consoles ship as a batch: the N64, SNES, and Genesis
  conversions together are a week of work with disproportionate reach in
  the communities that will notice a new converter.
- Small text formats (subtitles, vCard, iCalendar, GPX, BibTeX, Intel HEX)
  are the cheapest way to grow the format count with things people use.
- Anything marked External waits for the External tier plumbing; it is
  listed so the plan for it is visible, not because it is near.

## Sources consulted

- N64 ROM byte orders: [N64 ROM format reference](http://n64dev.org/romformats.html), [Doctor V64](https://en.wikipedia.org/wiki/Doctor_V64), [n64romconvert](https://docs.rs/n64romconvert).
- N64 saves: [N64SaveConverter](https://github.com/Ninjiteu/N64SaveConverter), [Save converters, Emulation General Wiki](https://emulation.gametechwiki.com/index.php/Save_converters), [ra_mp64_srm_convert](https://lib.rs/crates/ra_mp64_srm_convert).
- SNES headers: [ROM file formats, SNESdev Wiki](https://snes.nesdev.org/wiki/ROM_file_formats), [super-beheader](https://github.com/aitorciki/super-beheader).
- Genesis SMD: [.smd, Sega Wiki](https://sega.fandom.com/wiki/.smd), [smd2bin](https://github.com/paulguy/smd2bin).
- Pages: [IWA, Just Solve the File Format Problem](http://fileformats.archiveteam.org/wiki/IWA), [Reverse Engineering iWork](https://andrews.substack.com/p/reverse-engineering-iwork), [python-pages](https://github.com/isoparametric/python-pages/), [pyiwa](https://github.com/ChloeTigre/pyiwa).
