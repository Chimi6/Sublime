# WAV -> AAC

**Latest** (2026-12-25, `fix/low-bitrate-audio`: an attack where two blocks meet no longer echoes back over the first, and the score is level or up to 0.03 dB better at the same bitrates; Attacks at low bitrates, below. Before that, 2026-12-23, `fix/aac-transients`: clicks of a millisecond are no longer lost, the score is 0.03 to 0.04 dB better at the same bitrates, the speed the same; Clicks, below. Before that, 2026-12-19, `feat/aac-encode`, first run, on a loaded machine: over thirteen recordings, at 96, 128 and 192 kbps stereo our noise-to-mask score is 2.1, 2.6 and 3.9 dB better than ffmpeg's own AAC encoder (-21.96, -25.06 and -29.91 dB against -19.86, -22.47 and -25.97, at 1 to 2% fewer bits) and 0.8 and 0.7 dB better than libfdk_aac at 96 and 128 kbps, 0.5 dB worse at 192 (PASS against ffmpeg everywhere); our signal-to-noise ratio is 1.5 to 2.1 dB under ffmpeg's and 4.8 to 7.3 under libfdk_aac's. On one core we encode 1.8 times as fast as ffmpeg's encoder at 128 kbps, 4.4 times at 192 and 3.6 times at the default quality (PASS), in 7 MB of memory against its 72; `--effort max` is level with it. The score is a proxy written here, not a listening test: see The score.)

## Purpose

LimeKit exports M4A where the browser's WebCodecs has no AAC encoder
(Firefox, Chrome on Linux); before this a site shipped ffmpeg for it.
A lossy encoder is judged on quality for its size: the same sound in
fewer bits, or a better sound in the same. Then on time and memory.
The decoder is `aac-wav.md`.

## Reference

ffmpeg 8.1.3's own AAC encoder (`-c:a aac`, its default two-loop coder
with its defaults: mid/side, TNS, PNS and intensity stereo as it
decides), the encoder a page that ships ffmpeg gets, and libfdk_aac
(`-c:a libfdk_aac`), the Fraunhofer encoder, which is not free to ship
and stands for the best LC encoder there is. Both at `-b:a 96k`, `128k`
and `192k` beside our `--bitrate`; libfdk_aac's `-vbr 3`, `4` and `5`
beside our `--quality 50`, `80` and `90` for context. Each run on one
thread.

## The score

`sublime-bench wav-mp3 score`, the MP3 encoder's (`wav-mp3.md`, The
score, says what it is and is not): a noise-to-mask ratio by the
definitions of ITU-R BS.1387 (PEAQ, basic version), the mean over
bands and frames, in decibels; lower is better. Each encoder's file is
an M4A, decoded by ffmpeg, which cuts the priming as each file's edit
list says; the padding ffmpeg keeps at the end is cut by sox, so the
decoded file lines up with the original sample for sample. kbps is the
audio packets' bytes (ffprobe) over the recording's length: the
container's index and tags are not counted.

The caveats of `wav-mp3.md` hold, and two more here:

- Our encoder's constants were set on this score, on thirty-second
  excerpts of these recordings (the 13 of `temp/mp3/clips`); the table
  below is the recordings whole. It flatters ours if anything.
- Our signal-to-noise ratio is lower than both others' (1.5 to 2.1 dB
  under ffmpeg's, 5 to 7 under libfdk_aac's): we let more noise into
  the loud bands than they do, as much as the masking model allows, and
  spend the bits on the quiet ones. The score says the trade is right;
  it measures masking alone (no account of how tonal a masker is, of
  pre-echo within its 43 ms frames, or of stereo imaging), and a
  listener might hear otherwise. libfdk_aac is ahead of us on the
  waveform at every rate and on the score at 192 kbps.

## Inputs

The audio corpus (`bench/pairs/audio-corpus.bash`; `wav-flac.md` lists
the recordings and their licences), as it stood on this machine:
thirteen recordings at 44.1 or 48 kHz, 16 and 24 bits, twelve stereo
and one mono (speech-en, at 128 kbps for its one channel), 1.8 to 11
minutes each, 61 minutes in all. The two at 96 kHz are left out, as
for MP3. Speed on one recording (`rock-1644`, 4 min 41 s, 47.3 MB).

## Method

`bash bench/pairs/wav-aac.bash <recordings> <sublime> <sublime-bench>`.
Quality: every recording whole, three encoders, three rates and three
qualities, eight jobs at a time. Speed: three rounds, the encoders in
turn within a round, the median; one performance core by `taskset`.
Throughput is megabytes of WAV a second, the whole process. Memory is
the peak resident size. `node wasm/aac-time.mjs` times the three
WebAssembly modules.

**Pass line.** Quality for size: our score no worse than ffmpeg's
encoder's at a bitrate no higher. Speed: faster than ffmpeg's encoder
on one core. libfdk_aac is context.

## Constraints

- One machine, with other work on it (the load is recorded): speeds
  are within perhaps 15%, the `max` line most affected (the load rose
  from 7 to 25 while it ran); sizes and scores do not depend on load.
- ffmpeg's encoder overshoots its rate (by 1.2 to 1.7% on average, 5%
  on electronic-1644): the comparison is at its bitrate, which favours
  it.

## Results

### 2026-12-19, `feat/aac-encode`, first run

Machine: Intel Core i7-13700K (24 threads), Linux, rustc 1.100.1; load
average 7 to 25 while it ran. ffmpeg 8.1.3 with libfdk_aac.

Quality for size, the mean over thirteen recordings:

| Setting | Encoder | kbps | NMR (dB) | SNR (dB) | Segmental SNR (dB) | Disturbed frames (%) | Result |
|---|---|---|---|---|---|---|---|
| 96 kbps | ours | 96.3 | -21.96 | 18.04 | 18.29 | 0.1 | PASS (2.10 dB ahead of ffmpeg, at 0.8% fewer bits) |
| 96 kbps | ffmpeg aac | 97.1 | -19.86 | 19.50 | 20.28 | 0.4 | |
| 96 kbps | libfdk_aac | 96.0 | -21.20 | 24.18 | 25.70 | 0.1 | |
| 128 kbps | ours | 128.3 | -25.06 | 21.19 | 21.62 | 0.0 | PASS (2.59 dB ahead, 1.5% fewer bits) |
| 128 kbps | ffmpeg aac | 130.3 | -22.47 | 23.30 | 25.00 | 0.2 | |
| 128 kbps | libfdk_aac | 128.0 | -24.40 | 28.47 | 29.16 | 0.0 | |
| 192 kbps | ours | 192.3 | -29.91 | 27.10 | 27.63 | 0.0 | PASS (3.94 dB ahead, 1.5% fewer bits) |
| 192 kbps | ffmpeg aac | 195.2 | -25.97 | 28.93 | 32.25 | 0.1 | |
| 192 kbps | libfdk_aac | 192.0 | -30.38 | 31.92 | 32.36 | 0.0 | |
| `--quality 50` | ours | 95.9 | -22.11 | 18.00 | 17.95 | 0.1 | |
| `-vbr 3` | libfdk_aac | 98.3 | -21.62 | 24.97 | 25.78 | 0.0 | |
| `--quality 80` | ours | 157.3 | -27.67 | 24.24 | 24.22 | 0.0 | |
| `-vbr 4` | libfdk_aac | 128.8 | -24.21 | 28.30 | 28.90 | 0.0 | |
| `--quality 90` | ours | 189.1 | -30.15 | 27.26 | 27.16 | 0.0 | |
| `-vbr 5` | libfdk_aac | 189.0 | -29.49 | 32.54 | 32.69 | 0.0 | |

By recording, at 128 kbps (kbps, NMR):

| Recording | Ours | ffmpeg aac | libfdk_aac |
|---|---|---|---|
| classical-chamber-1644 | 128.3, -23.66 | 128.7, -21.62 | 128.0, -22.91 |
| classical-orch-24 | 128.3, -24.62 | 128.4, -22.10 | 128.0, -23.18 |
| classical-piano-1644 | 128.3, -29.25 | 128.2, -24.28 | 128.1, -28.26 |
| electronic-1644 | 128.2, -23.03 | 134.4, -21.31 | 128.0, -22.25 |
| electronic-24-ccby | 128.3, -23.86 | 131.3, -20.17 | 128.0, -23.92 |
| hyperpop-commons-ccby | 128.3, -24.84 | 129.8, -22.94 | 128.0, -24.07 |
| jazz-1644 | 128.3, -24.90 | 130.9, -22.39 | 128.0, -24.80 |
| rock-1644 | 128.3, -22.62 | 130.0, -21.18 | 128.0, -22.01 |
| rock-24-cc0 | 128.3, -22.84 | 130.5, -21.01 | 128.0, -22.77 |
| rock-surf-1644 | 128.3, -29.48 | 129.5, -26.83 | 128.0, -25.15 |
| speech-de | 128.3, -26.22 | 130.3, -23.16 | 128.0, -25.68 |
| speech-en (mono) | 128.3, -26.56 | 130.9, -24.30 | 128.0, -28.92 |
| techno-24-ccby | 128.3, -23.85 | 131.6, -20.77 | 128.0, -23.31 |

Speed and memory on one core, `rock-1644.wav` (47.3 MB); ffmpeg's
encoders at the rate beside ours (160 kbps against our `--quality 80`):

| Target | Ours | ffmpeg aac | libfdk_aac | Result (against ffmpeg aac) |
|---|---|---|---|---|
| wav -> m4a, 128 kbps: throughput (MB/s of WAV) | 27.3 | 15.3 | 22.9 | PASS (1.78x) |
| wav -> m4a, 128 kbps: peak memory (MB) | 7.0 | 72.1 | 72.0 | PASS |
| wav -> m4a, 192 kbps: throughput | 28.0 | 6.3 | 18.5 | PASS (4.4x) |
| wav -> m4a, 192 kbps: peak memory | 6.7 | 73.3 | 72.2 | PASS |
| wav -> m4a, `--quality 80`: throughput | 54.3 | 15.2 (160k) | 23.1 (160k) | PASS (3.6x) |
| wav -> m4a, `--quality 80`: peak memory | 6.8 | 72.2 | 71.8 | PASS |
| wav -> m4a, 128 kbps, `--effort fast`: throughput | 62.2 | 18.0 | 24.1 | PASS (3.5x) |
| wav -> m4a, 128 kbps, `--effort max`: throughput | 14.1 | 14.1 | 18.7 | level (under the highest load) |

The modules under node 24 (`node wasm/aac-time.mjs`), the same
recording, the least of three runs (load 2):

| Module | wav -> m4a, `--quality 80` | wav -> m4a, 128 kbps | `encodeAudio`, quality 80 |
|---|---|---|---|
| `sublime.wasm` | 1.99 s | 3.44 s | 1.99 s |
| `sublime-fast.wasm` | 1.47 s | 2.67 s | 1.48 s |
| `sublime-threads.wasm` | 1.47 s | 2.66 s | 1.47 s |

The three modules write the same bytes (6,711,453 at quality 80); the
encoder runs on one thread in each, so the threaded module is the fast
one's speed. The binary writes a file a few bytes apart from theirs:
the transform's sines and cosines come from each platform's maths
library. The rate control's logarithms and powers are our own
(`src/io/aacenc/math.rs`), since the threaded module's WASI library
differs from the others' in the last bit, and a search that tips on it
moved its bytes.

A second run after `math.rs` (load 3, but the pinned core ran every
encoder at half speed for its first half): 128 kbps 12.5 against
ffmpeg's 6.9 MB/s (1.8x), 192 kbps 11.8 against 6.1 (1.9x), quality 80
22.7 against 6.4 (3.5x); then, at full speed, `--effort fast` 22.6
against 15.3 and `max` 17.8 against 18.2. The ratios hold; the
absolute numbers want a quiet machine (Tech Debt).

`--effort fast` at 128 kbps scores -23.39 dB on the excerpts (balanced
-25.00, ffmpeg -21.84 there); `max` scores what balanced does: it
probes for the bits more closely and gains nothing the score sees.

### Clicks, 2026-12-23, `fix/aac-transients`

`python3 bench/pairs/clicks.py <recordings> <sublime>...`: 1024 clicks of
a millisecond, one at every offset within a frame, over silence, noise at
-60 dB and two recordings at a quarter of their level. Each cell is the
height of the lowest click (1 is whole) and how many came back under
half. ffmpeg 8.1.3's encoders beside ours, before (1.8.1) and after.

| kHz | Channels | Over | Setting | Before | After | ffmpeg aac | libfdk_aac |
|---|---|---|---|---|---|---|---|
| 48 | alike | silence | 128 | 0.99, 0 | 0.99, 0 | 0.99, 0 | 0.99, 0 |
| 48 | right 0.98 | silence | 128 | 0.79, 0 | 0.99, 0 | 0.99, 0 | 0.99, 0 |
| 48 | right 0.9 | silence | 128 | 0.03, 66 | 0.99, 0 | 0.99, 0 | 0.99, 0 |
| 48 | right 0.5 | silence | 128 | 0.03, 145 | 0.98, 0 | 0.99, 0 | 0.99, 0 |
| 48 | inverted | silence | 128 | 0.99, 0 | 0.99, 0 | 0.99, 0 | 0.99, 0 |
| 48 | left only | silence | 128 | 0.99, 0 | 1.00, 0 | 0.99, 0 | 0.99, 0 |
| 48 | 5.1 | silence | 128 | 0.79, 0 | 0.99, 0 | 0.99, 0 | 0.99, 0 |
| 48 | right 0.9 | silence | 64 | 0.03, 183 | 0.98, 0 | 0.98, 0 | 0.98, 0 |
| 48 | right 0.9 | silence | 96 | 0.03, 178 | 0.98, 0 | 0.99, 0 | 0.98, 0 |
| 48 | right 0.9 | silence | 192 | 0.90, 0 | 0.99, 0 | 1.00, 0 | 0.99, 0 |
| 48 | right 0.9 | silence | 256 | 0.98, 0 | 1.00, 0 | 1.00, 0 | 0.99, 0 |
| 48 | right 0.9 | silence | 128 fast | 0.03, 42 | 0.98, 0 |  |  |
| 48 | right 0.9 | silence | 128 max | 0.03, 109 | 0.98, 0 |  |  |
| 48 | right 0.9 | silence | q50 | 0.85, 0 | 0.85, 0 |  |  |
| 48 | right 0.9 | silence | q80 | 0.90, 0 | 0.90, 0 |  |  |
| 44.1 | right 0.9 | silence | 128 | 0.03, 1 | 0.99, 0 | 0.99, 0 | 0.99, 0 |
| 44.1 | right 0.9 | noise | 64 | 0.25, 1 | 0.84, 0 | 0.91, 0 | 0.92, 0 |
| 44.1 | right 0.9 | noise | 128 | 0.89, 0 | 0.87, 0 | 0.93, 0 | 0.98, 0 |
| 44.1 | right 0.9 | classical-piano-1644 | 64 | -0.04, 89 | 0.72, 0 | 0.93, 0 | 0.93, 0 |
| 44.1 | right 0.9 | classical-piano-1644 | 128 | -0.00, 4 | 0.82, 0 | 0.95, 0 | 0.98, 0 |
| 44.1 | left only | classical-piano-1644 | 96 fast | -0.00, 42 | 0.89, 0 |  |  |
| 44.1 | right 0.9 | rock-1644 | 64 | 0.01, 48 | 0.79, 0 | 0.86, 0 | 0.82, 0 |
| 44.1 | right 0.9 | rock-1644 | 128 | 0.02, 2 | 0.85, 0 | 0.89, 0 | 0.94, 0 |
| 44.1 | right 0.5 | rock-1644 | 96 fast | 0.01, 24 | 0.66, 0 |  |  |

What was lost and why, read from the encoder's state at each click: the
click's group of windows was written with every band empty, at a level
about 11 dB over the model's thresholds; its energy stands 10 dB over
its own. The level was that high because the window next to the click's
held the click's first or last samples (15 to 25 dB under the click) and
was grouped with silent windows, so it was coded to the threshold in
quiet, about 40 dB under itself, and took nearly all of the frame's
bits. A click that lay in the windows of attacks alone had an eightieth
of the perceptual entropy and came back whole. With equal channels the side is
nothing, half as many lines ask for bits, and the frame just fits.

Three smaller faults showed behind it: a frame after a hard one ended
its search for a level with a sixth of its bits used; at 64 kbps over
music the level still passed an attack's 10 dB honestly; and two scale
factors either side of an empty band could be further apart than a
difference can say.

The recordings score no worse. Whole, 96, 128 and 192 kbps: -21.99,
-25.10 and -29.94 dB, against -21.96, -25.05 and -29.91 before, at the
same bitrates (96.3, 128.3, 192.3). The thirty-second excerpts (bitrate
and score, before and after):

| Setting | Before | After |
|---|---|---|
| 32 kbps | 32.1, -14.37 | 32.1, -14.39 |
| 64 kbps | 64.1, -18.20 | 64.1, -18.23 |
| 128 kbps, `--effort fast` | 128.3, -23.38 | 128.3, -23.46 |
| 128 kbps, `--effort max` | 128.2, -25.00 | 128.2, -25.03 |
| `--quality 50` | 97.7, -22.18 | 97.4, -22.19 |
| `--quality 80` | 160.4, -27.78 | 160.1, -27.78 |
| `--quality 90` | 192.7, -30.24 | 192.4, -30.24 |

Speed on `rock-1644` is unchanged: processor seconds, the least of three
runs in turn (eight for `fast`), on a machine under load, before and
after: 1.97 and 1.94 at 128 kbps, 1.99 and 1.98 at 192, 1.03 and 1.03 at
quality 80, 1.24 and 1.11 at `--effort fast`, 2.75 and 2.40 at `max`.

The MP3 encoder on the same clicks (`--mp3`, 1152 offsets) keeps every
one above 0.85 at 128 kbps, and LAME above 0.80; at 64 kbps over the
piano one of ours comes back at 0.35 (LAME's lowest is 0.80). Mended on
2026-12-25 (`wav-mp3.md`, Attacks at low bitrates).

### Attacks at low bitrates, 2026-12-25, `fix/low-bitrate-audio`

`python3 bench/pairs/attacks.py <recordings> <sublime>... --over
silence,classical-piano-1644,jazz-1644`: a click or a burst of noise, each
of a millisecond, at every offset within a frame, over silence and two
recordings at a quarter of their level, mono and stereo (the right channel
at 0.9), 44.1 and 48 kHz, 48 to 128 kbps, all decoded by ffmpeg and
measured under 7 kHz. A cell: the decibels an attack kept of its energy
(least, mean), how many lost more than 3 dB; the pre-echo of the 20 ms
before it, in decibels under it (mean, worst). Machine: Intel Core
i7-13700K, Linux, under load (no matter to these); ffmpeg 8.1.3.

| Sound | Over | Channels | kHz | kbps | Before (1.10.1) | After | ffmpeg aac | libfdk_aac |
|---|---|---|---|---|---|---|---|---|
| click | classical-piano-1644 | stereo | 44.1 | 48 | -2.2 (-0.6), 0; -22 (-9) | -2.1 (-0.5), 0; -22 (-15) | -0.5 (-0.1), 0; -21 (-15) | -1.1 (-0.2), 0; -29 (-20) |
| click | classical-piano-1644 | stereo | 44.1 | 64 | -2.4 (-0.6), 0; -23 (-8) | -2.4 (-0.5), 0; -23 (-15) | -0.7 (-0.1), 0; -23 (-15) | -0.5 (-0.1), 0; -34 (-26) |
| click | classical-piano-1644 | stereo | 44.1 | 128 | -1.6 (-0.3), 0; -30 (-12) | -1.3 (-0.3), 0; -30 (-20) | -0.4 (-0.1), 0; -35 (-21) | -0.1 (-0.0), 0; -44 (-37) |
| click | jazz-1644 | stereo | 44.1 | 48 | -2.2 (-0.5), 0; -18 (-8) | -2.4 (-0.5), 0; -18 (-8) | -1.4 (-0.1), 0; -16 (-7) | -1.0 (-0.2), 0; -22 (-12) |
| click | jazz-1644 | stereo | 44.1 | 64 | -2.3 (-0.5), 0; -19 (-8) | -2.3 (-0.5), 0; -19 (-11) | -1.3 (-0.1), 0; -18 (-7) | -0.8 (-0.1), 0; -24 (-14) |
| click | jazz-1644 | stereo | 44.1 | 128 | -1.3 (-0.3), 0; -26 (-15) | -1.7 (-0.3), 0; -26 (-15) | -0.6 (-0.1), 0; -24 (-9) | -0.2 (-0.0), 0; -32 (-21) |
| burst | silence | mono | 44.1 | 48 | -0.4 (-0.0), 0; -55 (-21) | -0.4 (-0.0), 0; -52 (-27) | -0.1 (-0.0), 0; -42 (-34) | -0.4 (-0.0), 0; -51 (-34) |
| burst | silence | mono | 44.1 | 64 | -0.3 (-0.0), 0; -63 (-23) | -0.5 (-0.0), 0; -61 (-35) | -0.1 (-0.0), 0; -43 (-34) | -0.3 (-0.0), 0; -53 (-30) |
| burst | silence | mono | 44.1 | 128 | -0.1 (-0.0), 0; -79 (-34) | -0.1 (-0.0), 0; -80 (-58) | -0.1 (-0.0), 0; -44 (-26) | -0.2 (-0.0), 0; -54 (-35) |
| burst | classical-piano-1644 | stereo | 44.1 | 48 | -5.0 (-0.8), 6; -11 (5) | -2.3 (-0.7), 0; -12 (-1) | -60.0 (-1.3), 167; -9 (-1) | -3.3 (-0.7), 3; -16 (-4) |
| burst | classical-piano-1644 | stereo | 44.1 | 64 | -2.2 (-0.7), 0; -13 (5) | -2.2 (-0.7), 0; -13 (-3) | -20.2 (-1.0), 74; -12 (-1) | -6.6 (-0.5), 1; -20 (-9) |
| burst | classical-piano-1644 | stereo | 44.1 | 128 | -2.0 (-0.6), 0; -19 (4) | -2.4 (-0.6), 0; -20 (-10) | -24.0 (-0.6), 58; -22 (-5) | -0.8 (-0.1), 0; -33 (-23) |
| burst | jazz-1644 | stereo | 44.1 | 48 | -9.8 (-0.7), 10; -5 (4) | -13.1 (-0.7), 6; -5 (4) | -19.5 (-1.6), 205; -4 (5) | -6.9 (-0.9), 23; -8 (1) |
| burst | jazz-1644 | stereo | 44.1 | 64 | -2.7 (-0.7), 0; -6 (3) | -2.7 (-0.7), 0; -6 (3) | -23.6 (-1.7), 176; -5 (7) | -9.4 (-0.7), 8; -10 (-1) |
| burst | jazz-1644 | stereo | 44.1 | 128 | -1.6 (-0.5), 0; -13 (-4) | -2.5 (-0.5), 0; -13 (-4) | -21.3 (-1.4), 164; -9 (2) | -2.0 (-0.3), 0; -17 (-6) |

Over all 96 cells, attacks that lost more than 3 dB: 40 before, 23 after,
2552 with ffmpeg's encoder, 82 with libfdk_aac. By bitrate, bursts: 34 to
19 at 48 kbps, 1 to 0 at 64, 2 to 1 at 96, none at 128.

What was wrong was one thing, though it had been noted as two. A long
block before a short one ends in a short slope, which falls over the
first 64 samples of the short block's first stretch; an attack in those
samples was in the long block too, and its noise spread over all of it.
The worst echo of a burst over the piano was up to 6 dB *over* the burst;
it is 1 to 19 dB under now. The bursts that came out wrong at 64 kbps were
these. Both blocks are short now when the attack is there.

Not all is better. The mean echo in silence is up to 7 dB higher (-63 to
-56 dB at the most, still under both other encoders' or level), since more
frames have two short blocks to pay for. And at 48 kbps over the jazz a
frame still runs out of bits now and then: one click of 1024 is lost
in mono (-29 dB; the least before was -2.0), and one in stereo at 48 kHz
is 11 dB down (4.5 before).
Which one it is moves with every change to the reservoir; the number over
all the 48 kbps cells of clicks is 3, as before.

`clicks.py` over the excerpts loses none at any setting, before or after.
Its lowest click over the rock recording is a little lower at 128 kbps
(0.83 to 0.79) and at 96 with `--effort fast` (0.67 to 0.60); the others
are within 0.02 of what they were.

A frame is given a tenth of what the reservoir holds over half, not a
quarter, which makes up for what the short blocks cost ordinary music. The
thirty-second excerpts (bitrate and score, before and after):

| Setting | Before | After |
|---|---|---|
| 32 kbps | 32.1, -14.393 | 32.1, -14.393 |
| 48 kbps | 48.1, -16.158 | 48.1, -16.157 |
| 64 kbps | 64.1, -18.231 | 64.1, -18.232 |
| 96 kbps | 96.2, -21.964 | 96.1, -21.977 |
| 128 kbps | 128.2, -25.042 | 128.2, -25.053 |
| 192 kbps | 192.3, -29.932 | 192.3, -29.965 |
| 128 kbps, `--effort fast` | 128.3, -23.457 | 128.2, -23.475 |
| 128 kbps, `--effort max` | 128.2, -25.032 | 128.2, -25.042 |
| `--quality 50` | 97.4, -22.185 | 97.5, -22.187 |
| `--quality 80` | 160.1, -27.782 | 160.1, -27.784 |
| `--quality 90` | 192.4, -30.240 | 192.4, -30.243 |
| 48 kbps, mono | 48.2, -19.956 | 48.2, -19.945 |
| 64 kbps, mono | 64.2, -22.746 | 64.2, -22.748 |
| 96 kbps, mono | 96.3, -27.484 | 96.3, -27.529 |

No excerpt is more than 0.04 dB worse at any of them.

Speed: no slowdown to be seen, on a machine too busy for a fine answer
(load 9 to 37): processor seconds on one core for two and a half minutes of
music, the least of 15 runs taken in turn, with the old binary measured
twice. The two old ones are up to 9% apart, so less than that could hide.

| Setting | Before | Before again | After |
|---|---|---|---|
| 64 kbps | 0.773 | 0.845 | 0.809 |
| 128 kbps | 1.023 | 1.102 | 1.007 |
| `--quality 80` | 0.610 | 0.617 | 0.622 |

## What the numbers show

- **Quality for size: ahead of ffmpeg's encoder at every rate, by 2 to
  4 dB**, about what 25 to 45 kbps buys it, and level with libfdk_aac
  (ahead at 96 and 128, behind at 192). By recording we are ahead of
  ffmpeg's on all thirteen at 128 kbps and of libfdk_aac's on eleven
  (behind on electronic-24-ccby by 0.06 and on the mono speech by 2.4).
- **Where the bits go.** Against libfdk_aac we put 5 to 15 dB more
  noise in the loud low bands and 1 to 3 dB less in 2 to 12 kHz, and
  code to 18 kHz where it often stops lower: hence its higher SNR at a
  score near ours. The tilt towards the low bands (`psycho::TILT`) is
  the knob between the two; turned further, SNR rises and the score
  falls.
- **Speed.** One core: 1.8 times ffmpeg's encoder at 128 kbps and 4.4
  at 192 (its two-loop coder slows as the rate rises; ours does not),
  3.6 times at the default quality, which codes each frame once. The
  constant rate costs about two and a half probes a frame at the
  default effort.
- **Memory.** 7 MB, a tenth of ffmpeg's, for a file of any length:
  frames are written as they are finished, only the index is held.
