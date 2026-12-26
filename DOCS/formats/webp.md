# WebP

Google's web image format: a RIFF container around either a lossless
bitstream (VP8L: prefix-coded ARGB pixels with LZ77 and four
transforms) or a lossy one (a VP8 key frame, with an optional alpha
plane). Sublime reads both into the image hub (`src/io/webp`) and
writes both from it: lossless unless a `--quality` is given. This is the
living map of what the reader and writer handle, tied to the tests that
prove it.

## Status

- `webp -> png`, `webp -> bmp`: shipped, conditional (the pixels as
  libwebp decodes them; an animation keeps its first frame, a loss; ICC,
  Exif, and XMP chunks are dropped and reported by name).
- Animations to and from GIF and APNG, frame by frame, written lossless,
  or lossy with `--quality`: [gif.md](gif.md).
- `webp -> jpeg`: shipped, lossy (the JPEG writer's terms).
- `png -> webp`, `jpeg -> webp`: shipped, conditional (a lossless WebP
  of the 8-bit pixels; metadata dropped). `bmp -> webp`: lossless.
- `--quality 1` to `100` on any of them, animations included: a lossy
  WebP, reported as a loss (`the picture is coded lossy at quality 75,
  its colour at half the resolution`). Alpha is kept exactly.

Oracles (`tests/webp_suite.rs`, fixtures in `tests/fixtures/webp`
written by Pillow's libwebp 1.6 with the pixels it decodes beside each
as `.pix`): all 224 images decode bit for bit to libwebp's pixels, 147
lossless (every transform, color-cache size, and the alpha files) and
77 lossy (qualities 20 to 100, 7 sizes from 1 by 1, alpha compressed
and raw, all three alpha filters); all 6 corrupt files are refused;
every image survives our writer and reader unchanged, and Pillow reads
our files to the same pixels.

## What the reader does

| Part | Read |
|---|---|
| RIFF, `VP8 `, `VP8L` | the simple forms |
| `VP8X` | the extended form: `ALPH` joined to a lossy image; `ICCP`, `EXIF`, `XMP ` skipped and reported |
| `ANIM`, `ANMF` | every frame, blended with libwebp's integers and cleared to transparent (`animation.rs`); a still format gets the first |
| VP8L | prefix codes (simple and normal), meta prefix codes by tile, the color cache, LZ77 with the 120 plane codes, and the four transforms (predictor with all 14 modes, cross-color, subtract-green, color indexing with bundled indices), all in libwebp's arithmetic |
| VP8 | key frames: segmentation, both loop filters with sharpness and deltas, token partitions, the 16x16, chroma, and ten 4x4 intra modes with libwebp's frame-edge values, the inverse DCT and Walsh-Hadamard transforms |
| `ALPH` | raw or VP8L-compressed alpha, with the horizontal, vertical, and gradient unfilters |

Lossy macroblock rows stream through a window of two rows: each is
reconstructed, loop-filtered, and the row above it goes out through
libwebp's fancy chroma upsampler and fixed-point color conversion, so
the pixels are never held (4 MB peak on a 46 MB image). A lossless
image is decoded whole as ARGB, since its back-references reach
anywhere above.

## What the lossy writer does

`src/io/webp/encode`: one VP8 key frame, intra predicted. A quality is
libwebp's: the same number gives the same quantizer step (75 is index
26), so it looks about as people expect of `cwebp -q`.

| File | What |
|---|---|
| `planes.rs`, `yuv.rs` | rows into 4:2:0 planes as they come, chroma averaged by how much of each pixel is seen |
| `alpha.rs` | the `ALPH` chunk: the four filters, coded lossless; what is fully transparent gets a flat colour, which costs nothing |
| `analysis.rs` | up to four segments by detail (the mean logarithm of the variance of each 8x8): coarser steps where there is texture to hide the loss, finer ones where there is none |
| `search.rs` | the predictions of each macroblock, 16x16 against ten for each 4x4, by what they cost and lose; eight blocks at a time, in arrays a compiler makes vectors of |
| `quant.rs` | steps, rounding, and the trellis: the levels with the least sum of cost and error, errors of high frequencies weighing less |
| `tokens.rs`, `bits.rs` | what each level costs, the counts, the best probabilities for them, the boolean coder |
| `mod.rs` | rows of macroblocks on every thread there is, each a little behind the one above; the header; the partitions |

- `--effort fast` tries one prediction of each kind and rounds;
  `balanced` compares a few and runs the trellis on the one chosen;
  `max` runs it on every one compared.
- The bytes are the same for any number of threads and in every
  WebAssembly module.
- The first partition holds half a megabyte. A picture whose predictions
  need more is coded again with fewer 4x4 blocks, and at worst with none.
- A side is 16,383 pixels at most (lossless: 16,384).
- The bitstream follows RFC 6386; the search and its numbers are our own,
  tuned on photographs (`DOCS/benchmarks/webp-png.md`).

## What the lossless writer does

- While the rows seen have at most 256 colors they are held as a byte
  per pixel; such an image becomes a sorted palette with indices
  packed two, four, or eight to a pixel when there are few colors. The
  257th color turns what is held into ARGB words.
- Otherwise: subtract-green, then a predictor chosen per 16x16 tile
  from top, the average of left and top, select, and the gradient
  clamp by the smallest sum of residual magnitudes on every other row
  of the tile; residuals are computed in place.
- Symbols: runs copying the pixel to the left or the pixel above, a
  1024-entry color cache, literals; one set of five prefix codes,
  length-limited to 15 bits.
- `--effort` (the shared scale): `fast` writes the gradient predictor
  everywhere with no search; `balanced` (the default) scores four
  predictors on every other row by residual magnitude; `max` is a writer
  of its own (below).
- At `balanced`, a picture where most pixels equal the one before them
  (a drawing or a screenshot, not a photograph, dithered or not) is written a second time with copies from any distance
  (`dense.rs` with its `LIGHT` settings, no predictor), and the smaller of
  the two is kept. A picture that came out under an eighth of a bit a pixel
  is not tried again. Text and drawings repeat themselves from far above.
- `max`: every pixel's cheapest way is found by cost, among the longest
  copies from anywhere before it (hash chains, in stretches of 512K
  pixels, one to a thread), copies from the nearest distances, the colour
  cache (the size that is smallest of eleven) and a literal; tiles share
  sets of prefix codes, grouped by what joining them costs
  (`dense.rs`). Before it, one of all 14 predictors and a cross-colour
  transform is chosen for each tile by what its residuals cost under the
  picture's own statistics (`transforms.rs`). It is written without the
  predictors too, and the smaller is kept.
- `fast` and `balanced` go in two passes: the first chooses and counts every symbol and records
  its choices in two bits per pixel (a cache hit, the start of a
  copy) with a list of copy lengths; the second replays them to write.

## Known deviations

- Not written: metadata; lossy alpha; anything like `cwebp`'s sharp
  chroma (`-sharp_yuv`) and near-lossless modes.
- Below `max` the lossless writer uses no meta prefix codes and no
  cross-color transform: `cwebp -lossless -z 6` writes photographs about
  7% smaller than `balanced`, and takes many times as long. `max` is
  smaller than either.
- VP8 inter frames do not occur in WebP and are refused.

## Orientation

The `EXIF` chunk's orientation is not applied: Chromium and Firefox do
not apply it either. The rule for every format:
[orientation.md](orientation.md).
