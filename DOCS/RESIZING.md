# Resizing images

Every image writer (PNG, APNG, GIF, JPEG, WebP, HEIC, TIFF, BMP, TGA, QOI, PBM, PGM,
PPM, PAM, ICO) resizes the picture it writes when asked, and so does a
PDF page made from an image; a picture read out of a PDF is resized the
same way. Every frame of an animation is resized. The options are the same on the command line and in the
WebAssembly module (without the dashes there).

| Option | Meaning |
|---|---|
| `--width N`, `--height N` | The target size in pixels, 1 to 1,048,576. With one of them, the other keeps the aspect ratio (rounded to the nearest pixel, at least 1). |
| `--fit contain\|cover\|fill\|inside` | With both: `contain` (the default) fits the picture inside the box, aspect kept; `cover` fills the box, aspect kept, and crops the centre; `fill` stretches to exactly the box; `inside` is `contain` that never enlarges. `inside` with one side given never enlarges either. Needs `--width` or `--height`. |
| `--scale F` | Scales both sides by `F` (above 0; `0.5` halves them), rounded to the nearest pixel. Not with `--width` or `--height`. |
| `--sizes 16,32,48` | ICO only: the sizes the icon holds, each a square from 1 to 256 the picture is fitted into, in place of the standard sizes (16, 24, 32, 48, 64, 128, 256) that fit the source. A size larger than the source is enlarged. |

    sublime convert photo.jpg thumb.jpg --width 1024
    sublime convert photo.jpg square.webp --width 512 --height 512 --fit cover
    sublime convert scan.png half.png --scale 0.5
    sublime convert logo.png favicon.ico --sizes 16,32,48

    sublime.convert(bytes, "png", "jpeg", { width: 64 })
    sublime.convert(bytes, "png", "png", { width: 640, height: 480, fit: "cover" })

With any of these options an image also converts to its own format
(`photo.jpg` to `thumb.jpg`), which is otherwise refused as nothing to
convert; that conversion is the one reader and writer and is not in
`sublime paths`. A resize given for a conversion whose output is not an
image (or `--sizes` for anything but ICO) is warned of, and refused under
`--strict`, as every other option that does nothing is.

## What is reported

A resize is a loss the user asked for, and is reported as one, on the
command line (exit code 2) and in the module's `losses`:
`resized from 6000x4000 to 1024x683`. `cover` says what it cropped:
`resized from 4000x3000 to 512x512, cropping 500 pixels from the left and
500 from the right to cover the box`. A target the same size as the
source is no resize: nothing is reported, and the rows pass through as
read (a JPEG is then decoded to RGB rather than handed to a JPEG or HEIC
writer as YCbCr, so those bytes may differ slightly from a conversion
without the option). With no resize option the
conversion is exactly what it was before these options existed (checked
over every image fixture to every image format).

## Limits

The values given are checked when read: a side of 0 or past 1,048,576, a
scale of 0, below, not a number, or infinite, sizes outside 1 to 256, and
`--scale` with `--width` or `--height` are refused before anything is
read (exit code 4). The target is known only once the source's size is,
and a target past 1,048,576 on a side, or whose rows would pass the 2 GiB
budget (`limits::Dimensions`), is refused then, before any buffer is
sized from it (exit code 1, no file written).

## Order

The resize is the last thing done to the pixels the reader hands on: a
JPEG's Exif orientation has already turned it upright, and a HEIC's crop
and rotation are applied. In a path of several steps (`--via`) only the
last step, the one that writes the format asked for, resizes. 16-bit
samples stay 16-bit where the path keeps them without a resize (PNG,
TIFF, Netpbm). The resolution a file records is carried unchanged, so a
PDF page made from a resized image has the resized image's size.

## Filters

Each axis is filtered on its own (separable), across first, then down.

- **Shrinking** averages the source area each target pixel covers: a box
  the size of the pixel's footprint, partly covered source pixels
  weighted by how much of them falls inside it (area averaging,
  ImageMagick's `-filter Box`, which ours matches exactly on whole
  ratios). Every source pixel counts once, so nothing aliases and
  nothing rings, and it is the cheapest filter that is correct for a
  photograph; the ICO writer has shrunk this way since it was written. It
  is softer than Lanczos: about 46 dB PSNR against ImageMagick's Lanczos
  result on the benchmark photograph, where the image crate's Triangle
  scores 44 (`DOCS/benchmarks/resize.md`).
- **Enlarging** interpolates with Lanczos-3, a sinc windowed over three
  source pixels each side (six taps), normalised to sum to one, the edge
  pixel repeated past the edge. It is the sharpest of the common filters,
  and the one ImageMagick, Pillow, and the image crate offer as their
  best; Catmull-Rom would be cheaper by two taps, but the resampler is
  not where the time goes (an enlargement is mostly the writer's).
- An axis that is neither shrunk nor enlarged is copied (one tap of 1).
  `fill` may shrink one axis and enlarge the other; each uses its own
  filter.

Colour is resampled premultiplied by alpha and divided back out, so a
transparent pixel's colour does not bleed into its neighbours as a dark
or coloured fringe. Sums are in 32-bit floats and rounded to the nearest
sample once, at the end. Lanczos-3's negative lobes can overshoot; the
result is clamped to the sample range.

## Memory

The resampler is a sink between the reader and the writer
(`src/image/resample.rs`, `Resized`), fed a source row at a time.
Shrinking down adds each source row, filtered across, into the one or two
target rows it covers, and hands a target row on when its last source
row has come; enlarging keeps the last six filtered rows and makes each
target row from them. So a resize holds a few rows of the target's width
whatever the image's height, and a format whose reader and writer stream
(PNG, PPM, BMP, TGA, QOI, TIFF, JPEG out) converts a 6000 by 4000 photo
to a quarter in about 6 MB. Formats that hold the whole image to read or
write it (WebP, HEIC, an interlaced PNG) still do; the resize adds only
its rows.
