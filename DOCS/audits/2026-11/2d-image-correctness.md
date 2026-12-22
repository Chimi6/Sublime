# 2d-image-correctness: image decoding and encoding against ImageMagick and libheif

`A` = `<audit archive root>`,
`W` = `A/work/2d-image-correctness`. Repro inputs are in `W/repro/`.

Reference tools used: ImageMagick 7.1.2-3 (libjpeg-turbo, libpng, libtiff, libwebp), Pillow 13,
`cjpeg`/`jpegtran`, `cwebp`/`dwebp`/`webpmux`, `tiffcp`, tifffile, macOS `sips`, ffmpeg 9 (raw HEVC
planes), and for HEIC pillow-heif 1.8.1 (libheif 1.23.6, libde265 1.1.3, x265 4.3) in `W/venv`.
`heif-dec`/`heif-enc` 1.20.2 fail to load as installed (missing `libx265.215.dylib`); they work with
`DYLD_LIBRARY_PATH=/opt/homebrew/Cellar/x265/4.1/lib`, and I used them that way for a few files.
ImageMagick's HEIC module is missing, so `magick` cannot read HEIC here.

## 1. Summary

About 2,000 files decoded and over 1,300 encodes checked. The codecs themselves are in very good
shape: JPEG, WebP (lossy and lossless), PNG, QOI, Netpbm and TIFF decode bit for bit against the
reference libraries on everything they claim to read, HEVC planes match ffmpeg's decoder exactly, and
every lossless writer round-trips exactly through both ImageMagick and Pillow. The findings are all
in container and header handling, not in the codecs.

| Severity | Count |
|---|---|
| critical | 0 |
| high | 1 |
| medium | 3 |
| low | 6 |
| documented (not bugs) | 9, listed briefly |

## 2. Findings

### H1 (high) BMP with a V4/V5 header and BI_RGB compression decodes to an all-black image

- **Where:** `src/io/bmp/mod.rs:116-128`. `if bit_fields || header_size >= 108` reads the red, green
  and blue masks from the header whenever the header is V4 or V5, even when compression is BI_RGB (0).
  The mask fields only have meaning under BI_BITFIELDS; under BI_RGB a writer may leave them zero.
- **Repro:**
  `A/bin/sublime convert W/repro/h124-32-rgb-zeromasks.bmp out.png` (32-bit, V5 header, BI_RGB) and
  `W/repro/h124-16-rgb-zeromasks.bmp` (16-bit). The same happens with a 108-byte V4 header.
- **Observed:** exit 0, no warning, output is 37x23 pure black (`magick out.png -format '%[fx:mean]' info:` prints 0).
- **Expected:** the picture. Pillow and ImageMagick both read these files correctly (BGRX / 5-5-5
  defaults). 24-bit and palette V4/V5 files are unaffected (they never use the masks).
- **Caveat:** the inputs are synthetic (built to the spec with a script). I did not find a
  real-world writer that produces them on this machine, so "realistic" rests on the spec and on both
  reference readers accepting them.
- **Fix:** take masks from the header only when compression is BI_BITFIELDS (3) or
  BI_ALPHABITFIELDS (6); for BI_RGB use the 5-5-5 / 8-8-8 defaults. As a belt and braces, fall back to
  the defaults when all three colour masks are zero.

### M1 (medium) JPEG marked as RGB by its component IDs is decoded as YCbCr

- **Where:** `src/io/jpeg/reader.rs:1240`, `let rgb = frame.components.len() == 3 && adobe_transform == Some(0);`
- **Repro:** `A/bin/sublime convert W/repro/rgb-ids-RGB-nomarkers.jpg out.png`. The file is a
  3-component JPEG with component IDs `R`, `G`, `B`, no JFIF and no Adobe segment (made by removing
  the Adobe segment from a Pillow `keep_rgb=True` file).
- **Observed:** wrong colours, 10.6 dB against the source picture, exit 0.
- **Expected:** libjpeg-turbo (ImageMagick, Pillow) reads it as RGB, 38.5 dB against the source.
  libjpeg's rule with no JFIF and no Adobe marker: IDs 1,2,3 mean YCbCr, IDs `R`,`G`,`B` mean RGB.
- **Fix:** when there is neither a JFIF nor an Adobe segment and the three IDs are 0x52, 0x47, 0x42,
  treat the frame as RGB.

### M2 (medium) TIFF FillOrder 2 (LSB first) is ignored

- **Where:** `src/io/tiff.rs` tag parsing around lines 189-207; tag 266 is never read.
- **Repro:** `W/repro/rgb-lsb2msb.tif` (8-bit RGB, uncompressed, `tiffcp -f lsb2msb`) and
  `W/repro/bw-lsb2msb-lzw.tif` (same with LZW).
- **Observed:** the uncompressed file converts with exit 0 to garbage (every byte bit-reversed,
  8.8 dB against the reference). The LZW file fails with `TIFF bad LZW code`, and a PackBits one with
  `TIFF PackBits data cut short`: misleading, the files are valid.
- **Expected:** the picture (libtiff, ImageMagick, Pillow), or a clear refusal.
- **Fix:** when FillOrder is 2, reverse the bits of each strip or tile byte before decompression; or
  refuse with "FillOrder 2 is not supported" and list it in `tiff.md`.

### M3 (medium) Exit code 0 ("success, lossless") after conversions that lose data

- **Where:** `src/converters/image.rs`: only `report_png_notes` and its siblings (lines 281-335,
  "16-bit samples reduced to 8 bits") call `context.loss`. Alpha flattening, lossy re-encoding,
  thresholding and icon downscaling are described in the path's fidelity text (line 461 `JPEG_LOSS`,
  505-520) but never raised as a loss.
- **Repro:** `A/bin/sublime convert W/enc/src/rgba.png x.jpg; echo $?` prints 0 with no `loss:` line;
  the same for `.heic`, `.ppm`, `.pbm`. `A/bin/sublime convert W/enc/src/big-rgba.png x.ico; echo $?`
  prints 0 although a 1301x1027 image became 256x202. By contrast `rgb16.png -> x.bmp` exits 2.
- **Expected:** `DOCS/CONTRIBUTING.md` and `--help` define 0 as lossless and 2 as "completed with
  loss". A script trusting the exit code treats RGBA to JPEG as lossless.
- **Fix:** raise a loss when a writer actually flattens non-opaque alpha, re-encodes lossily,
  thresholds, or downsizes; or reword the exit-code contract to say 2 covers only losses detected in
  the data.

### L1 (low) TIFF Orientation tag is ignored without a warning

- **Where:** `src/io/tiff.rs`; tag 274 is not read.
- **Repro:** `W/repro/orient6.tif` (211x157, Orientation 6). Output is 211x157, not 157x211; the PDF
  page is also unrotated; no warning.
- **Classification:** libtiff's tools, Pillow, and ImageMagick without `-auto-orient` do the same, so
  this is a consistency and documentation gap more than a decoding bug. JPEG and HEIC orientation are
  honoured, and `tiff.md` lists resolution, EXIF, ICC and XMP as dropped but not orientation.
- **Fix:** turn the rows as the JPEG path does (`src/io/orient.rs`), or warn and document it.

### L2 (low) BMP 16-bit alpha masks are dropped silently

- **Where:** `src/io/bmp/mod.rs:153`, `let has_alpha = bits == 32 && alpha != 0;`
- **Repro:** `W/repro/argb1555.bmp` (ImageMagick `-define bmp:subtype=ARGB1555`; also ARGB4444).
- **Observed:** opaque RGB, exit 0, no warning. Colours are right (and better rounded than
  ImageMagick's). `bmp.md` does say alpha is read from 32-bit images only, so this is close to
  documented; the gap is the missing warning.
- **Fix:** honour the alpha mask at 16 bits, or warn that it was dropped.

### L3 (low) OS/2 BMP (12-byte core header) is refused as "bad pixel offset"

- **Where:** `src/io/bmp/mod.rs:359`: the streaming reader rejects a pixel offset under 54 before
  `layout()` can report `unsupported header size 12`.
- **Repro:** `W/repro/bmp2-24.bmp` (ImageMagick `-define bmp:format=bmp2`).
- **Fix:** read the header size first and report "OS/2 BMP (12-byte header) is not supported", or
  read it (24-bit and RGBTRIPLE palettes are simple).

### L4 (low) TIFF alpha is only found in the first extra sample

- **Where:** `src/io/tiff.rs:373` and `:411` use `tags.extra.first()`.
- **Repro:** `W/dec/tiff3/rgb-2extras-b.tif` (ExtraSamples = unspecified, unassociated alpha).
- **Observed:** opaque output, exit 0. With alpha first and an unspecified channel second, ours is
  exact (and ImageMagick is the one that is wrong on the planar variant).
- **Fix:** search the ExtraSamples list for the first 1 or 2 and use that sample.

### L5 (low) HEIC premultiplied-alpha flag (`prem`) is ignored

- **Where:** `src/io/heif/` (no reference to `prem` anywhere).
- **Repro:** `W/repro/premult.heic` (`heif-enc --premultiplied-alpha`).
- **Observed:** colour samples are passed through as stored. `heif-dec` does the same; Apple's
  `sips` does not (it divides by alpha). Rare in practice; worth a line in `heic.md`.

### L6 (low) Doc nits found while checking claims

- `DOCS/formats/png.md` intro says the writer "writes 8-bit images"; it writes 16-bit too (verified
  exact), as the rest of the page says.
- `DOCS/formats/tiff.md` "What the writer does" lists only 8-bit output; 16-bit gray, gray+alpha,
  RGB and RGBA are written (verified exact through ImageMagick).
- `tiff.md` says nothing on Orientation or FillOrder (L1, M2).
- `heic.md` says an 8-bit BT.601 full-range 4:2:0 HEIC hands its planes to JPEG "whatever the
  quality"; confirmed (4:2:0 at `--quality 100`), but other HEICs switch to 4:4:4 at 90, so the same
  flag gives different subsampling depending on the source's matrix. Fine, just surprising.

### Documented losses confirmed (not bugs)

- JPEG CMYK/YCCK and arithmetic coding are refused with clear errors.
- BMP RLE is refused. Note that ImageMagick writes RLE8 by default for palette BMPs
  (`magick in.png -type Palette out.bmp`), so this refusal is easy to hit with real files.
- TIFF: tiled data under 8 bits, JPEG-in-TIFF, CCITT, Zstandard, BigTIFF, float and signed samples
  refused; palette colour maps use the high byte (matches Pillow, up to 1 level off ImageMagick);
  only the first IFD is read, even when it is a reduced-resolution thumbnail.
- PNG 16-bit interlaced and 16-bit with a tRNS key come out at 8 bits (exit 2, loss reported).
- 16-bit to 8-bit uses the high byte (up to 0.99 level from rounding).
- HEIC 4:2:0 chroma is interpolated, so RGB differs from libheif's nearest-neighbour output by up to
  about 30 levels at chroma edges (see below; ours is the more accurate).
- WebP, TIFF and others drop ICC and Exif with a warning; PNG metadata is not read.
- ICO takes the largest entry; a Pillow BMP-entry icon with a broken AND mask reads opaque.
- Gray JPEG to HEIC is written 4:2:0 with flat chroma.

### Reference-tool quirks (ours is right)

- ImageMagick misreads gray+alpha TGA (ours equals Pillow), 2- and 4-bit min-is-white TIFF (ours
  equals Pillow and the tag), planar TIFF with two extra samples, and scales 5-bit BMP channels and
  10/12-bit Netpbm with float rounding (ours uses exact rounding). It reads a 32-bit BI_RGB BMP's
  fourth byte as alpha; ours and Pillow read it opaque.
- libheif's video-range YCbCr to RGB is 1 level off on most pixels; ours is within 0.504 of the
  exact float result on every file checked.
- `heif-enc 1.20.2 --cut-tiles` on a JPEG with an Exif orientation writes `irot` on each tile rather
  than on the grid; libheif and `sips` then show scrambled tiles, ours shows a coherent (unrotated)
  picture. A broken file, not a finding.

## 3. Checked and fine

**Decoding (ours to PNG or PAM, compared with the reference decode)**
- PNG: 58 generated files (gray 1/2/4/8/16, palette 1/2/4/8, tRNS palettes and keys, gray+alpha,
  RGB/RGBA 8 and 16, each interlaced, sizes 1x1 to 33x17) plus the 116 PngSuite files against
  ImageMagick: exact except the documented 16-bit cases.
- JPEG: 199 files, all exact against libjpeg-turbo: baseline and progressive; 4:4:4, 4:2:2, 4:2:0,
  4:4:0, 4:1:1, 4:1:0 and ten unusual sampling layouts from `cjpeg -sample`; qualities 1 to 100
  (16-bit quantization tables); grayscale; Adobe RGB; restart intervals in blocks and rows, with
  progressive; non-interleaved and custom progressive scan scripts; optimized tables; `jpegtran`
  rotated and cropped files; 1.65-megapixel files; all eight Exif orientations (colour, gray,
  progressive, big-endian Exif, Exif after JFIF) against `-auto-orient`. The 140 repo fixtures too.
- TIFF: 254 generated (none/LZW/Deflate/PackBits x strips/tiles/single strip x gray, gray+alpha,
  RGB, RGBA at 8 and 16 bits, predictor, big-endian, planar, associated alpha, palette, bilevel both
  polarities, 2/4-bit, CMYK), 64 from `tiffcp` and Pillow, 22 from tifffile, 139 repo fixtures.
  Exact, or within 0.5 level where un-premultiplying or CMYK conversion rounds differently.
- WebP: 31 from ImageMagick plus 43 from `cwebp` (lossy with segments, both loop filters, sharp
  YUV, partitions, alpha filters and qualities, 4000-pixel strips; lossless at every effort,
  palettes of 2 to 256 colours, near-lossless) all exact against `dwebp`; animations with frame
  offsets equal Pillow's first frame. 224 repo fixtures exact.
- BMP (bit-fields 565/555/444/10-10-10/odd masks, palettes with fewer colours, top-down, gaps before
  pixel data, V4/V5 24-bit), TGA, ICO, QOI, PNM/PAM (raw and plain, maxval 15 to 65535): exact
  against ImageMagick or Pillow apart from the findings and quirks above.
- HEIC: 118 files from x265 via libheif (4:2:0, 4:2:2, 4:4:4; 8, 10, 12 bits; alpha; lossless;
  BT.601/709/2020 at full and video range; sizes 1x1 to 640x480; several x265 tool sets, three
  slices), `sips` (single pictures, 512-pixel grids, grid with alpha, 10-bit), and the repo fixtures.
  4:4:4 files are within 1 level of libheif and lossless ones exact. For 4:2:0 and 4:2:2 I took the
  raw planes from ffmpeg's HEVC decoder and rebuilt RGB with the documented 3/4-1/4 interpolation in
  float: ours matches to 0.504 on every file, including all eight `irot`/`imir` orientations. The
  doc's "0.23% of samples one off" claim holds (0.05 to 0.5%). Alpha is exact. Grid luma is within
  0.9 level of libheif.

**Encoding (ours writes, the reference reads, compared with the source)**
- PNG (8 and 16-bit, all colour types, `--effort fast|balanced|max`, 371 files), TIFF, PAM, BMP,
  TGA, QOI, WebP (57 sources x efforts, including 1x1, palettes, random noise, fully transparent):
  exact through ImageMagick, and through Pillow where it reads the format.
- PPM/PGM/PBM: alpha over white, luma weights and the 128 threshold are as documented.
- ICO: planned sizes, source kept as the largest entry when it fits, aspect kept.
- JPEG: quality 10 to 100 monotone; PSNR within 0.7 dB of libjpeg-turbo at quality 85 (equal on most files);
  4:2:0 below 90 and 4:4:4 from 90; gray writes one component; restart markers on megapixel images
  read by libjpeg.
- HEIC: read by libheif and by `sips` at every size from 1x1, odd sizes, alpha, gray, 16-bit as
  10-bit, all three efforts; PSNR up to about 1 dB under x265 at the same quality number, in 20 to 30% fewer bytes.
  JPEG to HEIC and HEIC to JPEG (plane hand-over and converted paths) show no colour shift.

**Metadata**
- JPEG and HEIC to PNG, JPEG and HEIC: ICC profile byte-identical (including a 200 KB profile
  across several APP2 segments), Exif kept with sub-IFDs and GPS, orientation set to 1, pixels
  upright. TIFF and WebP drop both, as documented.
- DPI to PDF page size: PNG pHYs, JFIF inches and centimetres, TIFF both units, BMP; non-square
  density with a quarter turn gives the right swapped page (113.04 x 75.96 pt).
- `--effort` on JPEG and `--quality` on WebP warn as the docs say.

## 4. Not covered

- Truly large images (over about 2 megapixels) and the memory and streaming claims.
- Real camera files: every HEIC and JPEG was synthetic or a repo fixture; no iPhone original with
  both a grid and `irot`, no depth maps, bursts or HDR gain maps.
- HEIC grids from x265 (`heif-enc --cut-tiles` failed on PNG input here), 4:2:2 grids, `clap`
  crops other than the odd-size ones, cross-component prediction, `imir` combined with `irot` in
  unusual association orders.
- Whether the Exif orientation of a HEIC without `irot` should survive; ours always writes 1.
- Colour management: no check that carried ICC profiles are right for converted pixels (for
  example a P3 profile kept on an image whose pixels were not touched is correct, and that is all
  that happens today).
- CUR input, APNG, multi-image Netpbm, ICO BMP entries below 32 bits beyond the repo fixtures.
- The WebAssembly build, stdin/stdout paths, and batch mode.
- Byte-for-byte claims about writers matching Pillow (QOI, TGA, Netpbm); the repo tests cover them.
