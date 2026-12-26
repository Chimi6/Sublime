# GIF, and animations

GIF both ways (`src/io/gif`), animated or not, and the design every format
of animations shares (`src/image/animation.rs`): GIF, APNG
(`src/io/png/animation.rs`) and animated WebP (`src/io/webp/animation.rs`).
This is the living map of what is read and written, tied to the tests that
prove it.

## Families

Everything here is in the `animation` family, which the full product and the
bundle `sublime-images-animation` have. A build with `images` alone opens a
GIF, an animated WebP or an animated PNG as its first frame, reports the
frames it drops as a loss, and writes none of them animated
(`DOCS/CONTRIBUTING.md`, Images and animation).

## Status

- `gif -> apng`, `gif -> webp`: every frame, exact. `apng -> gif`,
  `webp -> gif`: every frame, exact where 256 colours a frame are enough.
- A format of still images takes the first frame, and the others are
  reported as a loss. PNG is one: `gif -> png` is a still image and
  `gif -> apng` an animation. A `.png` that has frames is read as the
  animation it is (`png -> gif`), and stays one when it is resized into
  itself; a plain PNG stays a plain PNG, also into `.apng`.
- Any image to GIF: exact with 256 colours or fewer, else a palette of its
  own (`--quality`, `--dither`, `--effort`).
- `--width`, `--height`, `--fit` and `--scale` resize every frame.

Oracles (`tests/animation_suite.rs`, `wasm/animation.mjs`; fixtures in
`tests/fixtures/animation`, made byte by byte by
`scripts/gen-animation-fixtures.py`): 14 GIFs, 14 APNGs and 4 WebPs, one for
each disposal and blend mode and for each oddity below, decode frame by frame
to the pixels Pillow and ffmpeg compose, to the bit. Where one of the two is
known to be wrong the script says so and the other is taken, checked against
Chrome's `ImageDecoder`. Every fixture goes through every format and back
unchanged.

## The model

A reader is a `FrameSource`: `info()` (canvas, how often it plays, the count
of frames when the file gives it first), `next_frame()`, and `skip_frame()`
to count without decoding. A `Frame` is the whole canvas as a player shows
it, RGBA with alpha not premultiplied, its `Delay`, and `changed`, the
rectangle outside which it is the frame before. Disposal, blending and
offsets are the reader's business (`Canvas`) and are not handed on.

A writer is a `FrameSink`: `frame(&Frame)`, then `finish()`, which may return
a `Patch` for a value at the file's start known only at its end (an APNG's
count of frames, a WebP's size), and `losses()`. It chooses rectangles and
disposal by itself (`Planner`): a frame waits for the next, which decides
whether it is kept, cleared, or taken back, whichever leaves least to draw.

    let (_, mut source) = open_frames(&gif_bytes, 40_000_000)?;
    let info = source.info();
    let options = FrameOptions { plays: info.plays, ..Default::default() };
    let size = (info.width, info.height);
    let mut sink = frame_sink("apng", &mut output, size, &options)?;
    while let Some(frame) = source.next_frame()? {
        // `frame.pixels` is the reader's canvas, drawn on again by the next
        // call: copy it to keep it. Or hand on a Frame of your own pixels.
        sink.frame(&frame)?;
    }
    if let Some(patch) = sink.finish()? {
        output.seek(SeekFrom::Start(patch.offset))?;
        output.write_all(&patch.bytes)?;
    }

**Before a frame is decoded**, `scan_frames(&bytes, most_pixels)` gives the
canvas's size, the count of frames, each one's delay and how often it plays.
It steps over a GIF's blocks and a WebP's chunks and sums a PNG's against
their checksums; nothing is decompressed, so it takes about as long as
reading the bytes. (A PNG that is cut short is the exception: whether its last
frame is whole only its image data can tell, so its frames are decoded.)

**Limits and errors.** Both take the most pixels a canvas may have and refuse
a larger one, by its header, before room is made for it. Errors are
`FrameError { code, message }`: `not-animation`, `too-large`, `truncated`,
`damaged`. An error of `next_frame` (`FrameError::from`) is about what comes
next: every frame before it was whole.

**One palette for a GIF.** `FrameSink::observe(pixels)` shows a sink a frame
before the first is written; once any was, all frames are set in one palette
chosen for what was shown. `FrameOptions` has the other choices: `colors`,
`lossy`, `palette` (given, kept in its order), `merges`.

`open_frames` and `frame_sink` are in `sublime::converters::frames`; the
readers and writers behind them (`GifReader`, `GifWriter`, `ApngReader`,
`ApngWriter`, `WebpReader`, `WebpAnimationWriter`) can be used directly, and
`GifReader` and `ApngReader` read from any `Read`. The browser's side is in
`wasm/README.md`, "Animations a frame at a time". Sublime owns the codecs:
changing frames, their order or their timing is the caller's.

**Memory.** A reader holds one canvas (and, for a frame that is taken back,
what it covered), a writer two (a GIF's a third once a frame was reduced) and
the compressed frame at hand, however many frames there are. A frame is
written when the one after it is known. A GIF or APNG is read and written as a stream. A WebP file
is held compressed when read, and when written to a pipe.

**Two passes.** A palette shared by all frames and an APNG's count of frames
stand before the first frame, so a conversion to GIF or APNG goes through its
source twice (a pipe is held for it). A GIF whose frames have 256 colours or
fewer between them becomes an APNG with a palette.

## Timing

The readers say what the file says. **Browsers show a frame of 10 ms or less
(0 or 1 hundredths) for 100 ms.** That is a player's rule, not the file's: it
is not applied when an animation is read or converted, and `0` stays `0`. A
program that plays frames uses `Delay::shown_milliseconds()` (`shownDelay` in
JavaScript).

GIF counts hundredths. A delay it cannot hold is rounded, and what one frame
is rounded by the next makes up, so 30 frames a second come out as 30, 40, 30
ms and last what they should. A delay over 10 ms is never written as less
than 20, which browsers would slow to 100: 60 frames a second become 50. Both
are reported.

`plays` is how often the animation plays in all, 0 for without end. GIF's
Netscape extension counts repeats after the first time, as browsers do, and
its absence means once.

## What the reader does

| Part | Read |
|---|---|
| Screen | its size; a first image past its edge widens it, as browsers and Pillow have it. The background colour is not used |
| Palettes | shared and local; an index past the palette, and a file with none, is black |
| Images | interlaced or not, transparent index, anywhere on the screen; what lies outside is not drawn |
| Disposal | 0 and 1 keep, 2 clears to transparent (as browsers do, not to the background colour), 3 (and 4, from old writers) brings back what was there |
| Extensions | the graphic control and the repeat count (`NETSCAPE2.0`, `ANIMEXTS1.0`); comments, plain text, XMP, ICC profiles and other application data are left out, with a warning |
| LZW | GIF's variant (`src/io/gif/lzw.rs`): least significant bit first, code sizes 1 to 8, a full table kept until a clear code. `io::lzw` is TIFF's and PDF's, most significant bit first |

### Odd files

- No trailer, or bytes after the last whole image that are not GIF: the
  frames are kept, with a warning.
- Image data that ends early: the rest of the image is not drawn, with a
  warning. (Chrome refuses such a frame.)
- Data past an image's last row is passed over.
- A file cut inside a frame, a code that names no string, a code size over
  8: an error, after the frames before it. A conversion fails; a program
  that reads frames has the ones before.

### Limits

A canvas has at most 2^27 pixels (`limits::CANVAS`). The pixels frames may
clear, draw and compare are counted (`limits::FRAME_PIXELS`: 2^32, and 4,096
more for every byte of the file), since a frame of 20 bytes can cover the
whole canvas. An APNG or WebP frame outside its canvas, and APNG chunks out of
order, are refused.

## What the writer does

- **Rectangles.** The first frame covers the canvas. Each later one stores
  the smallest rectangle around what changed, with what did not change in it
  as the transparent index. A frame that changes nothing is one pixel, with
  its time.
- **Palettes.** The shared one when it has a frame's colours, else an exact
  one of its own, else (over 256 colours, or `colors`) one chosen for what is
  drawn; with observed frames or a palette given, that one only. To choose, the
  frame's colours are split where that takes away most error and settled by
  k-means (4 rounds, 1 with `--effort fast`, 16 with `max`), distances
  weighted for the eye.
- **Dithering** (`--dither`), only for frames whose palette was chosen:
  `diffusion` (the default: Floyd and Steinberg's, every other row the other
  way), `ordered` (an 8 by 8 pattern fixed to the canvas, which does not
  shimmer), `none`.
- **Quality** (`--quality`, 90): for frames set in a palette that lacks some of
  their colours, how much worse than the best new colour the one already shown
  may be and still be left (3 levels a channel at 90, none at 100), and how
  strongly errors are diffused. It is measured from what the viewer sees, so
  nothing adds up. Frames whose colours fit are exact at every quality.
- **LZW.** Each frame is coded twice: with what did not change all
  transparent, and with each such pixel transparent or its own colour,
  whichever makes the longer string; the smaller is kept. A full table is
  cleared.
- **Lossy** (`lossy`, 0 to 200, for programs): a string may stand for pixels of
  near colours, gifsicle's idea. Of the strings that match, the one is taken
  that codes the most pixels for the least change, so a flat ground is not
  turned into its neighbour for one longer string.

## Known deviations

- A pixel is opaque or not there: alpha of 128 and more becomes opaque, less
  becomes transparent. Reported.
- Comments, XMP and the like are not carried.
- Frames of more than 256 colours could be written exactly in several layers
  with no delay between; browsers would show each for 100 ms, so they are not.
- One thread.

## APNG

Read: `acTL`, `fcTL`, `fdAT`, every colour type and depth, interlaced frames,
all three disposals and both blends (rounded as the specification's sample
does); a still image that is not part of the animation is left out of it, and
is what a still format gets. 16-bit samples become 8-bit. An `eXIf`
orientation turns every frame. Written: a palette when 256 colours do; RGB
when every frame is opaque and most of what changes changes wholly; else
RGBA, which can leave out what did not change. Each frame is tried with and
without PNG's row filters, plain and blended over, and the smallest is kept
(dithered frames want no filters: half the size). One
frame is written as a plain PNG. A palette given (`FrameOptions::palette`) is
written in its order, partly transparent colours and all, and a frame with
another colour is refused; what lies under a fully transparent pixel is not
kept. A delay that does not fit 16 bits becomes the nearest fraction that
does (33.333 ms is a 30th of a second). An animation's indexes are never packed
under 8 bits: ffmpeg composes such files wrongly.

## WebP

Read: lossy and lossless frames, blended with libwebp's integers. Written:
lossless frames, or lossy ones with a `--quality` (`WebpOptions::quality`),
which is reported as a loss. Its delays are thousandths.

A lossy frame is the same rectangle a lossless one is. Blocks of 16x16 pixels
in which nothing changed are left transparent and the frame is blended, when
that is smaller than the whole rectangle; what shows through is the earlier
frame as it was coded, so errors do not add up. A frame of at most 256 colours
is coded lossless too, and the smaller of the two is kept (not at
`--effort fast`): drawings often are both exact and smaller that way.
