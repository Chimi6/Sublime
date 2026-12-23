# JPEG

The photograph format: 8-bit samples in YCbCr, transformed in 8 by 8
blocks, quantized by a table scaled from a quality setting, and
Huffman-coded. Sublime reads baseline and progressive JPEG into the
image hub (`src/io/jpeg/reader.rs`) and writes baseline JPEG from it
(`src/io/jpeg/writer.rs`), since 0.20.0, so a JPEG reaches PNG and BMP
and comes from them. This is the living map of what the reader and
writer handle, tied to the tests that prove it.

## Status

- `jpeg -> png`, `jpeg -> bmp`: shipped, conditional (the pixels as
  decoded, turned upright by the Exif orientation; the ICC profile and
  Exif go into PNG and JPEG output, the Exif's orientation set to 1;
  XMP and comments are dropped and reported by name). Streams: rows go
  out one MCU row at a time and no image is held (6 MB peak on a 46 MB
  image), except that a turned or mirrored image is held whole to be
  turned. A JPEG embedded in a PDF unchanged is turned by its drawing.
  All eight orientations match what Quick Look shows.
- `png -> jpeg`, `bmp -> jpeg`: shipped, lossy (re-encoded at
  `--quality`, 85 by default; alpha flattened onto white; metadata
  dropped). Streams: sixteen rows at a time.
- `--quality <1-100>` on `convert` and batch conversion. `--effort`
  does nothing for JPEG yet (warned of, as any option a path does not
  use).

Oracles (`tests/jpeg_suite.rs`, fixtures in `tests/fixtures/jpeg`
written by Pillow's libjpeg-turbo with the pixels it decodes beside
each as `.pix`): all 140 images decode bit for bit to libjpeg-turbo's
pixels, across seven sizes from 1 by 1, four kinds of content, 4:4:4,
4:2:2, and 4:2:0 chroma, qualities 10 to 100, grayscale, optimized
Huffman tables, restart intervals, and progressive scans; all 6 corrupt
files are refused; damaged ones by the million (an ignored test, run by
hand) are read or refused without a panic; our writer's files read back close to the source,
closer as quality rises within each subsampling, and Pillow reads
them. At quality 85 on a real photograph our file is the same size
and PSNR as libjpeg-turbo's.

## What the reader does

| Part | Read |
|---|---|
| SOI, SOF0, SOF1, SOF2 | baseline, extended sequential, and progressive frames of 8-bit samples with one or three components (grayscale, YCbCr, or RGB when an Adobe segment says so); sampling factors 1 to 4, each dividing the largest (4:2:0, 4:2:2, 4:4:4, 4:1:1 and the like; fractional ratios are refused) |
| DQT, DHT, DRI | quantization tables (8- and 16-bit), Huffman tables (a nine-bit lookahead table and the canonical walk past it), restart intervals with RST markers honored |
| SOS | an interleaved baseline scan streams MCU row by MCU row; scans of one component and progressive scans (DC first and refinement, AC first and refinement with end-of-band runs) collect into coefficient buffers and decode at the end; together they may do so much work (`limits::JPEG_SCANS`: 128 passes over the largest image read, thousands over a photograph), past which the file is refused |
| APP0, APP1, APP2, APP14, COM | JFIF noted; Exif applied for the orientation and handed on; ICC profile parts joined and handed on; XMP and comments dropped and reported; the Adobe transform flag honored |
| EOI | the end; a truncated file is refused |

Decoding matches libjpeg-turbo, which is what browsers and Pillow
produce: the accurate integer IDCT (`jidctint`, with a flat-block
shortcut), triangle ("fancy") upsampling for 2:1 horizontal, vertical,
and both, and libjpeg's fixed-point YCbCr conversion. The file is read
whole (its entropy-coded data is one bit stream) and the pixels are
never held.

## What the writer does

JFIF baseline: the standard quantization tables scaled by the IJG
formula (5000/q below 50, 200 - 2q above), so a quality number means
what it means everywhere; 4:2:0 chroma below quality 90 and 4:4:4 from
90 up (the jpeg-encoder crate's rule); the standard Huffman tables of
Annex K, which let the encoder stream; the accurate integer FDCT
(`jfdctint`) with quantization by reciprocal multiply; libjpeg's
fixed-point RGB to YCbCr; 4:2:0 chroma from each 2x2 block's summed
RGB, rounded once, as each pair of rows comes in (a band holds luma and
the halved chroma, not its RGB); edges padded by replication. An image
of a megapixel and up has a restart interval each MCU row, so its bands
encode on every thread (decided by size alone: the bytes do not depend
on the machine). Gray input writes one component.
Alpha is flattened onto white before conversion. A source that is
already JFIF's YCbCr 4:2:0 (an 8-bit BT.601 full-range HEIC) hands its
planes over instead of RGB rows, and they are encoded as they are, at
4:2:0 whatever the quality.

## Known deviations

- Not read: CMYK and YCCK (four-component Adobe files), 12-bit
  samples, arithmetic coding, lossless and hierarchical JPEG, and a
  height given late by a DNL marker.
- The writer offers no progressive output or optimized Huffman
  tables; the standard tables cost a few percent of size against
  optimized ones, and the restart markers of a large image 0.02%.
- Flat graphics with hard color edges lose more to 4:2:0 chroma than
  photographs do; the `image` crate's 4:2:2 default scores far higher
  on them at a larger file. Choosing the subsampling from the chroma's
  own detail is the lever.
