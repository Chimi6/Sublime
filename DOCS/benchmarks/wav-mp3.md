# WAV -> MP3

**Latest** (2026-12-25, `fix/low-bitrate-audio`: at constant rates the score is 0.05 to 0.19 dB better at the same bitrates, and far fewer attacks are lost at 48 to 96 kbps, though still more than with LAME; Attacks at low bitrates, below. Before that, 2026-12-10, `feat/mp3`, first run, on a loaded machine: over thirteen recordings, at LAME's bitrates to within 1%, our noise-to-mask score is level with LAME's at `-V5` (-21.49 dB against -21.51), 0.6 dB behind at `-V2` (-26.25 against -26.86), 1.0 dB behind at `-V0`, and 0.9 to 1.6 dB behind at 128, 192 and 320 kbps constant (FAIL on quality for size everywhere but `-V5`); on one core we encode at 0.8 times LAME's speed at a variable rate (18.3 against 22.9 MB/s at `-V2`; FAIL) and 0.6 times at a constant one, 1.1 times at `--effort fast`; on every core 3.4 times LAME, which has one thread; peak memory 6.3 to 6.7 MB against 5.5 (FAIL). The score is a proxy written here, not a listening test: see The score.)

## Purpose

The first lossy codec of the audio cycle, with our own encoder. Browsers
have no MP3 encoder, and a site that wants one ships ffmpeg's (10 MB)
for LAME alone. A lossy encoder is judged on quality for its size: the
same sound in fewer bits, or a better sound in the same. Then on time
and memory. The decoder is `mp3-wav.md`.

## Reference

LAME 3.100 (`lame`), the encoder every other is measured against, run
as a process: `-V0`, `-V2`, `-V5` beside our `--quality 100`, `80`
(the default) and `50`, and `-b 128`, `192`, `320` beside our
`--bitrate`. Our levels are set to land on LAME's bitrates on this
corpus, so the quality rows compare at equal size to within 1%. LAME
runs on one thread; it has no other mode. `ffmpeg -c:a libmp3lame` is
the same encoder inside ffmpeg, timed for context.

## The score

There is no MP3 quality without a listener, and no listening test was
run. What stands in for one is a noise-to-mask ratio computed by
`sublime-bench wav-mp3 score` (`bench/src/pairs/wav_mp3.rs`, whose
header says exactly what it computes): each encoder's file is decoded by
`lame --decode`, which cuts the padding so the result lines up with the
original sample for sample, and the difference is weighed against what
the original masks, by the definitions of ITU-R BS.1387 (PEAQ, basic
version): an ear model of 2048-sample frames, bands a quarter of a Bark
wide, level-dependent spreading, forward masking. The number is the mean
over bands and frames, in decibels; lower is better, and 1 dB is about
what 15 kbps buys either encoder between `-V5` and `-V0`.

What it is not:

- It is not PEAQ. It is one of PEAQ's eleven variables, without the
  network that turns them into a grade, written here and not run against
  PEAQ's conformance data. ViSQOL and PEAQ were not available on this
  machine: building a downloaded PEAQ (`peaqb`) was refused by the
  session's permissions, and GstPEAQ is not installed.
- It is a masking model of the same kind as an encoder's own, so it
  rewards noise shaped by masking, which both encoders do; it was also
  what our model's numbers were set against, on thirty-second excerpts
  of the same recordings, so it flatters ours if anything. It takes no
  account of how tonal a masker is, which encoders must (ours gives
  tones 12 to 19 dB more than noise, at a cost in bits this score does
  not credit; LAME does likewise).
- A frame is 43 ms: pre-echo inside a frame, the main thing block
  switching is for, is invisible to it. So is stereo imaging.
- "Disturbed frames" (some band more than 1.5 dB over the mask) is zero
  for both encoders at every setting here: the score cannot separate
  them on that.

The signal-to-noise ratio is listed because it is not a model: LAME's is
3 to 6 dB higher than ours at equal size. LAME spends more of its bits
on the loudest (low, tonal) components than our model asks for; our
score does not say whether that is audible, and a listener might.

## Inputs

The audio corpus (`bench/pairs/audio-corpus.bash`; `wav-flac.md` lists
the recordings and their licences), as it stood on this machine:
thirteen recordings at 44.1 or 48 kHz, 16 and 24 bits, twelve stereo
and one mono, 1.8 to 11 minutes each, 61 minutes in all: chamber,
orchestra and piano, rock, surf, jazz, three electronic, speech in
English and German. The two recordings at 96 kHz are left out: MP3 does
not hold that rate and nothing here resamples. Speed is measured on one
recording (`rock-1644`, 4 min 41 s, 47.3 MB).

## Method

`bash bench/pairs/wav-mp3.bash <recordings> <sublime> <sublime-bench>`.
Quality: every recording whole, both encoders, six settings; kbps is the
file's bytes over the recording's length, tags and description frame
included. Speed: three rounds, the commands in turn within a round, the
median; one core by `taskset`, and ours once more on every core (24
threads: 8 performance cores with two threads each and 8 efficiency
cores). Throughput is megabytes of WAV a second, the whole process.
Memory is the peak resident size.

**Pass line.** Quality for size: our score no worse than LAME's at a
bitrate no higher. Speed and memory: LAME's on one core.

## Constraints

- One machine, with other work running on it (the load is recorded):
  speeds are within perhaps 10%; sizes and scores do not depend on load.
- The bitrates were matched to LAME's on this corpus by setting our
  levels; on other music they will drift apart by a few percent either
  way (see the per-recording table).
- The modules are timed under node, not in a browser.

## Results

### 2026-12-10, `feat/mp3`, first run

Machine: Intel Core i7-13700K (24 threads), Linux, rustc 1.100.1; load
average 5 to 11 while it ran. LAME 3.100, ffmpeg 8.1.3.

Quality for size, the mean over thirteen recordings:

| Setting | Ours: kbps | LAME: kbps | Ours: NMR (dB) | LAME: NMR (dB) | Ours: SNR (dB) | LAME: SNR (dB) | Disturbed frames, ours / LAME (%) | Result |
|---|---|---|---|---|---|---|---|---|
| V0 (`--quality 100`) | 238.6 | 240.0 | -30.26 | -31.26 | 31.02 | 35.32 | 0.0 / 0.0 | FAIL (1.00 dB behind) |
| V2 (`--quality 80`) | 173.5 | 173.0 | -26.25 | -26.86 | 25.75 | 29.14 | 0.0 / 0.0 | FAIL (0.61 dB behind) |
| V5 (`--quality 50`) | 114.7 | 114.2 | -21.49 | -21.51 | 19.97 | 23.04 | 0.0 / 0.0 | level (0.02 dB behind at 0.4% more bits) |
| 128 kbps | 128.0 | 128.0 | -22.29 | -23.27 | 20.17 | 21.59 | 0.0 / 0.0 | FAIL (0.98 dB behind) |
| 192 kbps | 192.0 | 192.0 | -27.23 | -28.15 | 26.37 | 26.88 | 0.0 / 0.0 | FAIL (0.92 dB behind) |
| 320 kbps | 320.1 | 320.1 | -34.71 | -36.30 | 35.47 | 41.79 | 0.0 / 0.0 | FAIL (1.59 dB behind) |

By recording, at the default quality and at 192 kbps (kbps, NMR):

| Recording | Setting | Ours | LAME |
|---|---|---|---|
| classical-chamber-1644 | V2 | 172.0, -25.93 | 177.8, -26.64 |
| classical-orch-24 | V2 | 158.5, -26.29 | 172.5, -27.51 |
| classical-piano-1644 | V2 | 122.7, -28.65 | 157.6, -31.34 |
| electronic-1644 | V2 | 204.1, -25.66 | 206.6, -26.69 |
| electronic-24-ccby | V2 | 169.1, -25.14 | 174.1, -27.12 |
| hyperpop-commons-ccby | V2 | 219.2, -28.80 | 185.4, -26.99 |
| jazz-1644 | V2 | 212.0, -28.19 | 197.8, -28.03 |
| rock-1644 | V2 | 204.1, -26.67 | 196.2, -26.19 |
| rock-24-cc0 | V2 | 190.0, -24.51 | 182.2, -24.29 |
| rock-surf-1644 | V2 | 157.8, -26.25 | 141.4, -27.84 |
| speech-de | V2 | 154.0, -25.20 | 168.8, -27.25 |
| speech-en | V2 | 101.5, -24.05 | 110.3, -23.39 |
| techno-24-ccby | V2 | 190.3, -25.96 | 178.7, -25.88 |
| classical-chamber-1644 | 192 | 192.0, -27.20 | 192.0, -26.90 |
| classical-orch-24 | 192 | 192.0, -27.87 | 192.0, -27.59 |
| classical-piano-1644 | 192 | 192.1, -34.33 | 192.1, -31.92 |
| electronic-1644 | 192 | 192.1, -24.44 | 192.1, -25.44 |
| electronic-24-ccby | 192 | 192.0, -26.17 | 192.0, -27.39 |
| hyperpop-commons-ccby | 192 | 192.0, -26.76 | 192.0, -27.96 |
| jazz-1644 | 192 | 192.0, -26.16 | 192.0, -28.23 |
| rock-1644 | 192 | 192.0, -25.49 | 192.0, -26.01 |
| rock-24-cc0 | 192 | 192.0, -24.45 | 192.0, -25.07 |
| rock-surf-1644 | 192 | 192.1, -27.39 | 192.1, -31.28 |
| speech-de | 192 | 192.0, -26.85 | 192.0, -28.56 |
| speech-en | 192 | 192.1, -31.68 | 192.1, -32.65 |
| techno-24-ccby | 192 | 192.0, -25.23 | 192.0, -26.92 |

Speed and memory, `rock-1644.wav` (47.3 MB):

| Target | Ours, one core | LAME, one core | ffmpeg (libmp3lame), one core | Ours, every core | Result (one core, against LAME) |
|---|---|---|---|---|---|
| wav -> mp3, V2: throughput (MB/s of input) | 18.3 | 22.9 | 22.6 | 77.5 | FAIL (0.80x; 3.4x on every core) |
| wav -> mp3, V2: peak memory (MB) | 6.3 | 5.5 | 70.6 | 17.8 | FAIL (1.15x) |
| wav -> mp3, V5: throughput | 19.8 | 24.9 | 23.5 | 80.1 | FAIL (0.80x; 3.2x) |
| wav -> mp3, V5: peak memory | 6.5 | 5.6 | 70.9 | 17.4 | FAIL (1.16x) |
| wav -> mp3, V0: throughput | 16.7 | 20.5 | 19.5 | 67.5 | FAIL (0.81x; 3.3x) |
| wav -> mp3, V0: peak memory | 6.7 | 5.6 | 70.7 | 17.3 | FAIL (1.20x) |
| wav -> mp3, 192 kbps: throughput | 11.8 | 19.0 | 17.8 | 25.0 | FAIL (0.62x; 1.3x) |
| wav -> mp3, 192 kbps: peak memory | 6.6 | 5.5 | 70.2 | 17.2 | FAIL (1.20x) |
| wav -> mp3, V2, `--effort fast`: throughput | 25.7 | 22.6 (`-V2`) | | | PASS (1.14x), at 2.6% more bits |
| wav -> mp3, V2, `--effort max`: throughput | 15.4 | 20.1 (`-V2`) | | | FAIL (0.77x; `max` does what `balanced` does) |

The bytes on one core and on every core are the same at every setting
(the script compares them).

The modules under node 24 (`node wasm/mp3-time.mjs`), the same recording
at the default quality, the least of three runs:

| Module | wav -> mp3 | mp3 -> wav | Against the binary on one core (2.6 s, 0.5 s) |
|---|---|---|---|
| `sublime.wasm` | 5.17 s | 1.33 s | 2.0x and 2.6x the time |
| `sublime-fast.wasm` | 3.80 s | 0.53 s | 1.5x and level |
| `sublime-threads.wasm`, 8 threads | 1.10 s | 0.59 s | 0.4x and level |

The three modules and the binary write the same 7,167,755 bytes.

### Attacks at low bitrates, 2026-12-25, `fix/low-bitrate-audio`

`python3 bench/pairs/attacks.py <recordings> <sublime>... --mp3 --over
silence,classical-piano-1644,jazz-1644`: a click or a burst of noise, each
of a millisecond, at every offset within a frame, over silence and two
recordings at a quarter of their level, mono and stereo (the right channel
at 0.9), 44.1 and 48 kHz, 48 to 128 kbps, all decoded by ffmpeg and
measured under 7 kHz. A cell: the decibels an attack kept of its energy
(least, mean), how many lost more than 3 dB; the pre-echo of the 20 ms
before it, in decibels under it (mean, worst). Machine: Intel Core
i7-13700K, Linux, under load (no matter to these); ffmpeg 8.1.3.

| Sound | Over | Channels | kHz | kbps | Before (1.10.1) | After | LAME |
|---|---|---|---|---|---|---|---|
| click | classical-piano-1644 | stereo | 44.1 | 48 | -3.6 (-0.7), 3; -19 (-11) | -1.3 (-0.2), 0; -20 (-13) | -1.2 (-0.5), 0; -30 (-19) |
| click | classical-piano-1644 | stereo | 44.1 | 64 | -1.6 (-0.3), 0; -23 (-11) | -1.1 (-0.2), 0; -23 (-14) | -1.4 (-0.5), 0; -31 (-20) |
| click | classical-piano-1644 | stereo | 44.1 | 128 | -0.5 (-0.1), 0; -34 (-11) | -0.5 (-0.1), 0; -36 (-21) | -0.9 (-0.5), 0; -36 (-26) |
| click | jazz-1644 | stereo | 44.1 | 48 | -6.9 (-0.9), 12; -14 (-7) | -4.0 (-0.4), 1; -16 (-9) | -1.7 (-0.5), 0; -21 (-11) |
| click | jazz-1644 | stereo | 44.1 | 64 | -3.2 (-0.6), 1; -16 (-9) | -1.3 (-0.3), 0; -18 (-10) | -1.3 (-0.5), 0; -23 (-12) |
| click | jazz-1644 | stereo | 44.1 | 128 | -0.9 (-0.2), 0; -23 (-15) | -0.7 (-0.1), 0; -24 (-11) | -1.1 (-0.5), 0; -28 (-17) |
| burst | silence | mono | 44.1 | 48 | -1.4 (-0.1), 0; -34 (-11) | -0.9 (-0.1), 0; -35 (-11) | -3.0 (-0.5), 1; -28 (-14) |
| burst | silence | mono | 44.1 | 64 | -0.8 (-0.1), 0; -39 (-11) | -0.8 (-0.0), 0; -39 (-11) | -2.7 (-0.6), 0; -26 (-13) |
| burst | silence | mono | 44.1 | 128 | -0.8 (-0.0), 0; -41 (-11) | -0.8 (-0.0), 0; -41 (-11) | -2.0 (-0.5), 0; -39 (-21) |
| burst | classical-piano-1644 | stereo | 44.1 | 48 | -60.0 (-5.8), 590; -9 (-2) | -11.3 (-0.0), 24; -10 (-3) | -2.3 (-0.7), 0; -19 (-11) |
| burst | classical-piano-1644 | stereo | 44.1 | 64 | -18.5 (-0.3), 19; -11 (-3) | -3.2 (-0.0), 1; -13 (-6) | -2.9 (-0.7), 0; -19 (-11) |
| burst | classical-piano-1644 | stereo | 44.1 | 128 | -4.0 (-0.4), 3; -21 (-4) | -1.4 (-0.3), 0; -24 (-9) | -1.1 (-0.5), 0; -24 (-16) |
| burst | jazz-1644 | stereo | 44.1 | 48 | -60.0 (-11.9), 891; -2 (6) | -25.4 (-1.4), 206; -3 (6) | -9.2 (-0.8), 9; -8 (5) |
| burst | jazz-1644 | stereo | 44.1 | 64 | -60.0 (-6.5), 702; -4 (5) | -11.6 (-0.8), 127; -5 (5) | -5.5 (-0.7), 7; -9 (3) |
| burst | jazz-1644 | stereo | 44.1 | 128 | -2.8 (-0.6), 0; -9 (0) | -2.6 (-0.4), 0; -11 (-1) | -2.3 (-0.6), 0; -14 (-3) |

Over all 96 cells, attacks that lost more than 3 dB: 6306 before, 1023
after, 63 with LAME. By bitrate, bursts: 3797 to 651 at 48 kbps, 1552 to
269 at 64, 877 to 101 at 96, 9 to 0 at 128; clicks: 70 to 2 at 48, 1 to
none at 64. **LAME still keeps bursts better at 48 to 96 kbps** where the
music is loud: nearly all that are left are over the jazz.

The click that was thinned at 64 kbps over the piano (`clicks.py --mp3`,
the full recording): the lowest of 1152 came back at 0.35 of its height, and
does at 0.88 now, LAME's lowest at 0.80. `clicks.py` over the excerpts
loses none at any setting, before or after, and no lowest click is lower
than it was.

Three things were wrong:

- A constant rate fitted a frame to its bits by one global gain. A burst's
  lines are all of a size, and whole bands of them went to nothing at a
  gain that left the music's few high lines standing. A short block's
  noise is now raised band by band, and where a band is loudest no
  further than 9 dB under it, or what the model allows (`fit_attack`).
- The reservoir ran dry in loud passages, so an attack there had nothing
  to draw on. It is steered to three fifths full, and a short block gets a
  quarter of what it can spare.
- An attack in the last third of a granule made that granule's block
  short, when it is the next one's that holds it.

The steering helps everything else, too. The thirty-second excerpts
(bitrate and score, before and after):

| Setting | Before | After |
|---|---|---|
| 48 kbps | 48.1, -14.125 | 48.1, -14.312 |
| 64 kbps | 64.1, -15.955 | 64.1, -16.130 |
| 96 kbps | 96.1, -19.401 | 96.1, -19.565 |
| 128 kbps | 128.1, -22.268 | 128.1, -22.425 |
| 192 kbps | 192.2, -27.218 | 192.2, -27.327 |
| 320 kbps | 320.4, -34.628 | 320.4, -34.674 |
| 128 kbps, `--effort fast` | 128.1, -22.288 | 128.1, -22.417 |
| `--quality 50` | 116.2, -21.550 | 116.0, -21.535 |
| `--quality 80` | 176.1, -26.356 | 175.9, -26.349 |
| `--quality 100` | 242.7, -30.382 | 242.5, -30.379 |
| 48 kbps, mono | 48.1, -18.565 | 48.1, -18.755 |
| 64 kbps, mono | 64.1, -21.392 | 64.1, -21.601 |
| 96 kbps, mono | 96.1, -26.189 | 96.1, -26.398 |

One excerpt of the thirteen, the German speech, is 0.01 to 0.05 dB worse
at 48 to 128 kbps (0.03 to 0.10 mixed to mono); the English one is 0.05
worse at 192, and two are 0.01 worse at 320. At a variable rate, where only the attacks' blocks changed,
the files are 0.1 to 0.2 kbps smaller and the score up to 0.015 dB worse.

Speed: no slowdown to be seen, on a machine too busy for a fine answer
(load 9 to 37): processor seconds on one core for two and a half minutes of
music, the least of 15 runs taken in turn, with the old binary measured
twice. The two old ones are up to 9% apart, so less than that could hide.

| Setting | Before | Before again | After |
|---|---|---|---|
| 64 kbps | 1.617 | 1.626 | 1.538 |
| 128 kbps | 2.194 | 2.009 | 2.107 |
| `--quality 80` | 1.591 | 1.534 | 1.509 |

## What the numbers show

- **Quality for size: level with LAME at `-V5`, behind above it.** At
  equal bitrate our score is 0.6 dB short at the default (`-V2`) and
  1.0 dB at `-V0`: about 10 and 15 kbps worth. At a constant rate we are
  0.9 to 1.6 dB short. By recording it goes both ways (at `-V2` we score
  better on six of thirteen, mostly where we also spent more bits; LAME
  is well ahead on the piano, where it spends 28% more bits than we do,
  and on speech).
- **Why.** Not the transform or the Huffman coding, which are the
  format's. What is missing next to LAME: scalefactor sharing between
  granules; a noise allocation that trades bands against each other
  under a bit budget (ours meets each band's limit and moves one global
  gain to fit); at constant rates, analysis that knows the budget; and
  twenty years of tuning by ear. `--effort max` is the place for the
  first two.
- **Speed.** One core: 0.8 times LAME at a variable rate, 0.6 at a
  constant one (rationing re-quantises every granule in order, on one
  thread, which is also why a constant rate gains little from more
  cores). `--effort fast` is 1.14 times LAME for 2.6% more bits. On
  every core a variable rate runs at 3.2 to 3.4 times LAME: analysis is
  on all threads, the filter and the bit reservoir on one.
- **Memory.** About a megabyte over LAME on one core, and the same for
  a file of any length: frames are written as they are finished.
