# Picture -> SVG (tracing)

**Latest** (2026-12-23): closer to the drawing than potrace and vtracer at every size, in fewer nodes than vtracer's defaults on flat drawings; a slider's step at a megapixel in 5 to 20 ms

## Purpose

How near a traced picture comes to the drawing it was made from, in how many
nodes and bytes, and how soon a page can trace it again.

## Reference

potrace 1.16 (built from its source; one colour, `-s`), and vtracer 0.6.5
(`--preset poster`) and 1.0.0 (its defaults, and `--simplify 1 --optimize 2`).
None is a dependency of anything here.

## Method

`scripts/trace-check/compare.py <tracer> <size> <drawing.svg>...`: each
drawing is drawn at a size by Sublime, that picture traced, the tracing drawn
at four times the size, and compared with the drawing at that size. "Off" is
the share of pixels more than 50 of 255 away; "rms" the root mean square
difference. Every tracer's SVG is drawn by our renderer.

- **mono**: 32 symbolic icons of Adwaita and Breeze, made black on white.
- **colour**: 36 icons of Breeze (places, mimetypes, apps, preferences), on
  white. Most have gradients and shades.
- **flat**: 12 drawings made for this: a wordmark, serif and small text, a
  badge, a cartoon with outlines, five interlocked rings, thin lines, three
  colours meeting, a gradient, see-through circles.

## Results, 2026-12-23

| Set, width | Tracer | rms | Off (%) | Nodes, mean (median) | Bytes, mean |
|---|---|---|---|---|---|
| mono, 128 | **ours** | 4.17 | 0.23 | 43 (38) | 745 |
| | potrace 1.16 | 16.40 | 2.03 | 46 (42) | 1,219 |
| | vtracer 1.0.0 | 22.53 | 1.87 | 86 (82) | 2,422 |
| mono, 512 | **ours** | 2.28 | 0.07 | 55 (42) | 1,060 |
| | potrace 1.16 | 10.26 | 1.35 | 70 (58) | 1,586 |
| | vtracer 1.0.0 | 12.93 | 0.56 | 143 (136) | 4,150 |
| colour, 128 | **ours** | 7.71 | 0.48 | 321 (198) | 3,638 |
| | vtracer 0.6.5, poster | 13.02 | 1.46 | 260 (159) | 8,590 |
| | vtracer 1.0.0 | 13.74 | 1.47 | 184 (142) | 4,688 |
| | vtracer 1.0.0, simplified | 14.92 | 1.72 | 112 (78) | 2,851 |
| colour, 512 | **ours** | 4.38 | 0.03 | 500 (297) | 5,151 |
| | vtracer 0.6.5, poster | 9.64 | 0.66 | 425 (222) | 15,252 |
| flat, 250 | **ours** | 6.07 | 0.52 | 173 (110) | 2,923 |
| | vtracer 0.6.5, poster | 18.07 | 2.32 | 253 (206) | 8,868 |
| | vtracer 1.0.0 | 18.30 | 2.37 | 246 (209) | 6,751 |
| | vtracer 1.0.0, simplified | 19.49 | 2.58 | 126 (88) | 3,514 |
| flat, 1000 | **ours** | 3.01 | 0.09 | 204 (107) | 3,615 |
| | vtracer 0.6.5, poster | 9.89 | 0.54 | 542 (400) | 20,253 |
| | vtracer 1.0.0 | 9.91 | 0.54 | 528 (401) | 14,898 |

Two thirds of the flat set's "off" at 250 are its small text, whose strokes are
a pixel wide there.

potrace works on black and white at one threshold, so the half-covered pixels
of an edge tell it nothing; it is made for pictures of higher resolution, and
the gap closes as the size grows. In the colour set our nodes are more than
vtracer's: gradients are drawn in more bands.

## JPEGs, 2026-12-23

`scripts/trace-check/jpeg.py`: eight flat drawings (seven of the set above and
a mask in one blue) saved at qualities 50, 70, 85 and 95, with colours at half
and at whole resolution, as they are, and enlarged and saved again: 192
pictures. With `--colors` absent, 184 are traced in exactly the drawing's
colours, in 3,328 bytes and 0.49% off in the mean. The rest: a red line 1.5
pixels wide lost in five (colours at half resolution), one shade too many in
three.

## Small pictures, 2026-12-23

The colour set at 32, 48 and 64 pixels: 4.40, 1.77 and 1.33% off.

## Speed

`wasm/trace.mjs`, node 25, a picture of 1000 by 1000 with three shapes, the
least of eight runs, i7-13700K, `sublime-images-svg` (other work ran beside it):

| Changed | Small module (ms) | Fast (ms) | Threaded (ms) |
|---|---|---|---|
| `colors` (the picture looked at anew) | 46 | 20 | 19 |
| `despeckle` | 16 | 7 | 8 |
| `smoothing` or `corners` | 10 | 5 | 5 |

The first run of a page is some times that: the engine compiles the module's
code as it is first used. Of the pictures made to be slow (random bits, noise
at 64 colours with `--despeckle 0`, combs, zigzags and nested rings of 2.25
megapixels) the slowest took 2.3 s on the command line and wrote 1.9 MB.
