# WAV <-> FLAC

**Latest** (2026-12-10, `perf/flac`, fourth run, on a machine with other work running: over ten recordings the FLACs are 55.47% of the WAVs at fast against `flac -0`'s 57.59, 53.10% at balanced against `flac -5`'s 53.27, 53.02% at max against `flac -8`'s 53.08 (29 of 30 size rows pass; max is 1,452 bytes larger on one recording); on one core every time row passes: fast encodes at 341.5 and 406.1 MB/s against 259.9 and 303.0, balanced at 188.7 and 178.6 against 123.7 and 159.4, max at 62.6 and 74.8 against 51.6 and 63.1, and decode runs at 278.0 and 339.6 against `flac -d`'s 252.5 and 275.1; on the performance cores seven of eight time rows pass (fast 980.5 and 1013.1 against `flac -j 16`'s 809.8 and 816.1; max on the 96 kHz input 592.2 against 615.8, FAIL); peak memory passes at balanced and max on the 16-bit input with threads (11.4 MB against 12.6 and 12.5) and fails elsewhere: 5.0 to 6.8 MB on one core against 3.1 to 3.8, of which 4.6 is the program before it reads a sample.)

## Purpose

The lossless codec of the audio cycle, with our own encoder and
decoder. An encoder is judged three ways at once: how small the file
is (the samples are the same whatever the size, so a smaller file is
simply better), how long it takes, and how much memory. A decoder is
judged on time and memory; its output is the reference decoder's or it
is wrong.

## Reference

`flac` 1.5.0, the reference implementation, run as a process and timed
the same way: the pass line for every row. Each effort stands beside
the level it is meant to match or beat: `fast` beside `flac -0` (its
fastest), `balanced` beside `flac -5` (its default), `max` beside
`flac -8` (its highest preset). `flac` writes a seek table and 8 KiB
of padding by default, which ours does not, so it is run with
`--no-seektable --no-padding`: the sizes compare stream against
stream. On one core it is run as it is; on the performance cores it
is given `-j` for as many threads as there are cores in the set, the
closest thing to what ours does unasked.

`ffmpeg`'s FLAC encoder (`-c:a flac -compression_level 0|5|8`) and
decoder are a second tool, for context. The Rust crates are compiled
into the bench binary (`bench/src/pairs/wav_flac.rs`): `flacenc` at
its default configuration for encode (one setting, shown beside
`balanced`), `claxon` and `symphonia` for decode, each with `hound` on
the WAV side.

## Pass lines

- Encode, at each effort and on each recording: the FLAC is no larger
  than flac's at the level beside it.
- Encode and decode, on each shape, on one core and on the performance
  cores: not slower than flac.
- Peak memory: no more than flac's. (A line we do not expect to pass
  with threads: flac's encoder is frugal and ours keeps a few blocks
  in flight for every core.)

## Method

**Machine.** Recorded with each results block from the harness's
machine line.

**Inputs.** Real recordings, since a FLAC encoder's ratio means
nothing on synthetic tones: `bench/pairs/audio-corpus.bash` fetches
each from the Internet Archive into `bench/data/audio` (never
committed), checks it against its SHA-256, and decodes it to WAV. The
timed rows use two long files made from them: `cd`, the five 16-bit
44.1 kHz stereo recordings end to end (211 MB, 20 minutes 56
seconds), and `hires`, the two 24-bit 96 kHz ones (278 MB, 8 minutes
26 seconds). The size rows take each recording alone.

| Name | Recording | Format | Licence |
|---|---|---|---|
| classical-16-44 | Chopin, Cello Sonata Op. 65, II. Scherzo; Musopen's Complete Chopin ([archive.org](https://archive.org/details/musopen-chopin-complete-works-flac)) | 16-bit 44.1 kHz stereo, 4:42 | CC0 |
| rock-16-44 | Pure Camomile Jam, "Rebellion", Genetic Trance GT427 ([archive.org](https://archive.org/details/gt427PureCamomileJam-PureCamomileJam)): a band with vocals | 16-bit 44.1 kHz stereo, 4:41 | CC0 |
| surf-16-44 | The Pharaos, "Investigation", *The New Pharaos* ([archive.org](https://archive.org/details/krypto002)): instrumental guitar rock | 16-bit 44.1 kHz stereo, 3:51 | public domain dedication |
| electronic-16-44 | Scrap Heap, "The Notorious Oak Hill Youth Center in Laurel", *Ascent* ([archive.org](https://archive.org/details/ascent)) | 16-bit 44.1 kHz stereo, 2:50 | public domain dedication |
| jazz-16-44 | Breuss Arrizabalaga Quintet, *Nfamoudou-Boudougou*, track 2, Hazard Records HR038 ([archive.org](https://archive.org/details/hr038)): a live quintet | 16-bit 44.1 kHz stereo, 4:53 | public domain dedication |
| speech-16-44 | Duane Alan Paulson reading Leviticus 1, King James Version ([archive.org](https://archive.org/details/LeviticusKJV)) | 16-bit 44.1 kHz mono, 3:00 | public domain dedication |
| orchestra-24-48 | Beethoven, Symphony No. 3, III. Scherzo; Musopen's recording ([archive.org](https://archive.org/details/musopen-dvd-in-lossless-flac-format)) | 24-bit 48 kHz stereo, 5:49 | Public Domain Mark |
| rock-24-44 | Monplaisir, "Stage 1 Level 24", *Heat of the Summer* ([archive.org](https://archive.org/details/Monplaisir-HeatOfTheSummer)) | 24-bit 44.1 kHz stereo, 5:19 | CC0 |
| piano-24-96 | Kimiko Ishizaka, J.S. Bach, "Open" Goldberg Variations BWV 988, Aria ([archive.org](https://archive.org/details/OpenGoldbergVariations)) | 24-bit 96 kHz stereo, 5:00 | CC0 |
| live-rock-24-96 | "Brad Cordle Memorial", Chrome Lounge, Omaha, 2018-03-04, track 1, recorded by Jeff Jansen ([archive.org](https://archive.org/details/BradCordleMemorial)): a live blues-rock band | 24-bit 96 kHz stereo, 3:26 | CC0 by the taper only: the performers' rights are not cleared, so test use only |

Each was checked to be what it says: a continuous spectrum to its band
edge (no 16 kHz brick wall of a lossy source), a noise floor past 22
kHz in the two 96 kHz files, and 23 to 24 effective bits in the 24-bit
ones. The Musopen items are re-uploads of recordings Musopen released
to the public domain. No 24-bit 96 kHz studio recording outside
classical piano was found under a clear licence; the live recording
stands in, flagged.

**Statistics.** `bench/run.sh wav-flac`: the commands of a row (ours,
flac, ffmpeg, the crates) are run in turn, three rounds, and each
one's median wall clock of the whole process is reported (`alternated`
in the corpus script); peak resident memory from GNU `time`. One-core
rows are pinned to the fastest core; the rows on the performance cores
give every command the same sixteen logical processors (eight cores).
The size rows are not timed: each tool encodes each recording once.

## Threats to validity

- Ten recordings are a small corpus. The ratio between two encoders
  varies by recording more than between efforts (the size rows show
  it), so a margin of a few hundredths of a percent would flip on
  other music.
- One machine, with other work running on it (the load is noted with
  each block). Alternating the commands spreads a disturbance over all
  of them; margins under about a tenth are not settled by one run.
- Our binary is built for any x86-64 processor (SSE2 only, no runtime
  dispatch: the crate forbids `unsafe`), and `flac` and `ffmpeg` use
  AVX2 where the machine has it. The comparison is the tools as they
  ship, which is the point, but on an older machine the gap would
  narrow in our favour.
- `flac -j` is not `flac`'s default; a user who does not ask for
  threads gets the one-core rate from it and every core from ours.
- Files are read from and written to the page cache.
- The `flacenc` crate reads the whole WAV into memory before encoding
  (its API takes the samples), which is its memory line.

## Results

### 2026-12-10, `perf/flac`, fourth run

| Target | Ours | flac | ffmpeg | Rust crates | Result |
|---|---|---|---|---|---|
| wav -> flac, fast, cd (211.3 MB), one core: throughput (MB/s of input) [cpu 8] | 341.5 | 259.9 (-0) | 150.2 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, cd, one core: peak memory (MB) | 5.4 | 3.4 (-0) | 71.3 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, cd (211.3 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 980.5 | 809.8 (-0 -j 16) | 214.7 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, cd, the performance cores: peak memory (MB) | 8.7 | 6.1 (-0 -j 16) | 71.0 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, balanced, cd (211.3 MB), one core: throughput (MB/s of input) [cpu 8] | 188.7 | 123.7 (-5) | 175.8 | 25.3 (flacenc) | PASS |
| wav -> flac, balanced, cd, one core: peak memory (MB) | 5.6 | 3.6 (-5) | 71.5 | 1853.4 (flacenc) | FAIL |
| wav -> flac, balanced, cd (211.3 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 986.2 | 844.6 (-5 -j 16) | 210.4 | 121.9 (flacenc) | PASS |
| wav -> flac, balanced, cd, the performance cores: peak memory (MB) | 11.4 | 12.6 (-5 -j 16) | 70.8 | 1857.1 (flacenc) | PASS |
| wav -> flac, max, cd (211.3 MB), one core: throughput (MB/s of input) [cpu 8] | 62.6 | 51.6 (-8) | 90.0 | n/a (one setting: see balanced) | PASS |
| wav -> flac, max, cd, one core: peak memory (MB) | 6.1 | 3.5 (-8) | 71.4 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, max, cd (211.3 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 442.5 | 422.0 (-8 -j 16) | 98.0 | n/a (one setting: see balanced) | PASS |
| wav -> flac, max, cd, the performance cores: peak memory (MB) | 11.4 | 12.5 (-8 -j 16) | 71.3 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, hires (277.9 MB), one core: throughput (MB/s of input) [cpu 8] | 406.1 | 303.0 (-0) | 241.1 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, hires, one core: peak memory (MB) | 5.5 | 3.8 (-0) | 73.2 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, hires (277.9 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 1013.1 | 816.1 (-0 -j 16) | 298.2 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, hires, the performance cores: peak memory (MB) | 11.9 | 6.4 (-0 -j 16) | 72.7 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, balanced, hires (277.9 MB), one core: throughput (MB/s of input) [cpu 8] | 178.6 | 159.4 (-5) | 240.2 | 35.2 (flacenc) | PASS |
| wav -> flac, balanced, hires, one core: peak memory (MB) | 6.0 | 3.7 (-5) | 73.9 | 1674.1 (flacenc) | FAIL |
| wav -> flac, balanced, hires (277.9 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 990.0 | 839.5 (-5 -j 16) | 280.1 | 170.2 (flacenc) | PASS |
| wav -> flac, balanced, hires, the performance cores: peak memory (MB) | 18.6 | 12.4 (-5 -j 16) | 73.2 | 1678.1 (flacenc) | FAIL |
| wav -> flac, max, hires (277.9 MB), one core: throughput (MB/s of input) [cpu 8] | 74.8 | 63.1 (-8) | 131.5 | n/a (one setting: see balanced) | PASS |
| wav -> flac, max, hires, one core: peak memory (MB) | 6.8 | 3.6 (-8) | 73.6 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, max, hires (277.9 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 592.2 | 615.8 (-8 -j 16) | 140.8 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, max, hires, the performance cores: peak memory (MB) | 19.7 | 12.7 (-8 -j 16) | 73.1 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, classical-16-44 (47.4 MB): size (% of the WAV) | 41.05 | 41.24 (-0) | 41.50 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, classical-16-44 (47.4 MB): size (% of the WAV) | 39.31 | 39.35 (-5) | 39.53 | 39.36 (flacenc) | PASS |
| wav -> flac, max, classical-16-44 (47.4 MB): size (% of the WAV) | 39.24 | 39.24 (-8) | 39.49 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, rock-16-44 (47.3 MB): size (% of the WAV) | 75.82 | 76.57 (-0) | 76.31 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, rock-16-44 (47.3 MB): size (% of the WAV) | 73.13 | 73.20 (-5) | 73.44 | 73.19 (flacenc) | PASS |
| wav -> flac, max, rock-16-44 (47.3 MB): size (% of the WAV) | 72.96 | 72.96 (-8) | 73.37 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, surf-16-44 (38.8 MB): size (% of the WAV) | 46.79 | 68.63 (-0) | 47.49 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, surf-16-44 (38.8 MB): size (% of the WAV) | 43.69 | 43.92 (-5) | 44.19 | 43.83 (flacenc) | PASS |
| wav -> flac, max, surf-16-44 (38.8 MB): size (% of the WAV) | 43.56 | 43.57 (-8) | 43.96 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, electronic-16-44 (28.5 MB): size (% of the WAV) | 65.58 | 69.09 (-0) | 66.47 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, electronic-16-44 (28.5 MB): size (% of the WAV) | 62.70 | 63.20 (-5) | 63.41 | 62.80 (flacenc) | PASS |
| wav -> flac, max, electronic-16-44 (28.5 MB): size (% of the WAV) | 62.16 | 62.17 (-8) | 62.89 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, jazz-16-44 (49.3 MB): size (% of the WAV) | 76.22 | 79.72 (-0) | 76.92 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, jazz-16-44 (49.3 MB): size (% of the WAV) | 70.37 | 70.89 (-5) | 71.02 | 70.57 (flacenc) | PASS |
| wav -> flac, max, jazz-16-44 (49.3 MB): size (% of the WAV) | 70.18 | 70.19 (-8) | 70.54 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, speech-16-44 (15.1 MB): size (% of the WAV) | 59.96 | 60.13 (-0) | 61.23 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, speech-16-44 (15.1 MB): size (% of the WAV) | 58.58 | 58.69 (-5) | 58.98 | 58.70 (flacenc) | PASS |
| wav -> flac, max, speech-16-44 (15.1 MB): size (% of the WAV) | 58.44 | 58.46 (-8) | 58.85 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, orchestra-24-48 (95.9 MB): size (% of the WAV) | 57.96 | 58.12 (-0) | 58.25 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, orchestra-24-48 (95.9 MB): size (% of the WAV) | 56.42 | 56.42 (-5) | 56.50 | 56.85 (flacenc) | PASS |
| wav -> flac, max, orchestra-24-48 (95.9 MB): size (% of the WAV) | 56.40 | 56.40 (-8) | 56.50 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, rock-24-44 (80.6 MB): size (% of the WAV) | 62.86 | 65.39 (-0) | 63.08 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, rock-24-44 (80.6 MB): size (% of the WAV) | 62.20 | 62.22 (-5) | 62.28 | 62.30 (flacenc) | PASS |
| wav -> flac, max, rock-24-44 (80.6 MB): size (% of the WAV) | 62.15 | 62.15 (-8) | 62.25 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, piano-24-96 (164.5 MB): size (% of the WAV) | 48.27 | 48.48 (-0) | 48.37 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, piano-24-96 (164.5 MB): size (% of the WAV) | 45.54 | 45.82 (-5) | 45.84 | 45.77 (flacenc) | PASS |
| wav -> flac, max, piano-24-96 (164.5 MB): size (% of the WAV) | 45.52 | 45.69 (-8) | 45.65 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, live-rock-24-96 (113.3 MB): size (% of the WAV) | 46.90 | 47.08 (-0) | 47.50 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, live-rock-24-96 (113.3 MB): size (% of the WAV) | 44.76 | 44.88 (-5) | 45.39 | 57.03 (flacenc) | PASS |
| wav -> flac, max, live-rock-24-96 (113.3 MB): size (% of the WAV) | 44.75 | 44.82 (-8) | 45.33 | n/a (one setting: see balanced) | PASS |
| flac -> wav, cd (123.3 MB, 211.3 MB of samples), one core: throughput (MB/s of decoded samples) [cpu 8] | 278.0 | 252.5 (-d) | 210.8 | 200.4 (claxon), 247.1 (symphonia) | PASS |
| flac -> wav, cd, one core: peak memory (MB) | 5.0 | 3.1 (-d) | 68.5 | 5.8 (claxon), 5.8 (symphonia) | FAIL |
| flac -> wav, cd (123.3 MB, 211.3 MB of samples), the performance cores: throughput (MB/s of decoded samples) [cpus 0-15] | 371.6 | 251.3 (-d) | 981.1 | 198.7 (claxon), 241.1 (symphonia) | PASS |
| flac -> wav, cd, the performance cores: peak memory (MB) | 5.2 | 3.1 (-d) | 70.0 | 5.7 (claxon), 5.7 (symphonia) | FAIL |
| flac -> wav, hires (126.3 MB, 277.9 MB of samples), one core: throughput (MB/s of decoded samples) [cpu 8] | 339.6 | 275.1 (-d) | 295.2 | 211.5 (claxon), 239.8 (symphonia) | PASS |
| flac -> wav, hires, one core: peak memory (MB) | 5.2 | 3.3 (-d) | 69.7 | 5.9 (claxon), 5.9 (symphonia) | FAIL |
| flac -> wav, hires (126.3 MB, 277.9 MB of samples), the performance cores: throughput (MB/s of decoded samples) [cpus 0-15] | 507.2 | 273.8 (-d) | 107.2 | 207.8 (claxon), 242.4 (symphonia) | PASS |
| flac -> wav, hires, the performance cores: peak memory (MB) | 5.2 | 3.4 (-d) | 69.1 | 5.8 (claxon), 5.8 (symphonia) | FAIL |

pinning: cpus 0-15 (bench_pin=set); runs a command: three alternated rounds (each row names its cores: the fastest one, or the performance cores)
commit: 00e29fb
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

Load average 7.5 before the run and 5.1 after, on 24 logical
processors: other builds were running, as in every block here. The
commands of a row are alternated, so a disturbance falls on all of
them; margins under a tenth are not settled by one run (the run before
this one, a quarter of an hour earlier at load 8, read the one-core
rows within 3% of these but for two: `flac -d` on `cd`, 216.5 there
and 252.5 here against our 219.8 and 278.0, and max on `hires`, which
then fitted sixteen coefficients and read 55.0 against 58.8).

Against the third run, row by row:

- **Fast passes `flac -0` on one core: 1.31 and 1.34 times it** (0.78
  and 0.87 in the third run), with the same files but for a few bytes
  (55.47% of the WAVs against 57.59%). On the performance cores 1.21
  and 1.24 (0.82 and 0.78).
- **Decode passes `flac -d` on one core: 1.10 and 1.23** (0.83 and
  0.88), and 1.48 and 1.85 on the performance cores.
- **Balanced: 1.53 and 1.12 on one core** (1.33 and 1.33), smaller than
  `flac -5` on all ten recordings (nine) by 0.32% in total (0.26%). The
  96 kHz input is where it gave speed for size: nine blocks in ten
  there have two stereo pairings close enough that both are coded. On
  the performance cores 1.17 and 1.18 (0.91 and 0.99).
- **Max: 1.21 and 1.19 on one core** (1.07 and 1.07), no larger than
  `flac -8` on nine recordings (six), 0.10% smaller in total. On the
  performance cores 1.05 and 0.96 (1.03 and 0.85): a tie, see below.
- **Memory with threads**: 8.7, 11.4 and 11.4 MB on `cd` (13.6, 17.2,
  25.8) and 11.9, 18.6, 19.7 on `hires` (14.3, 21.7, 34.3). Two rows
  pass. On one core nothing moved (5.0 to 6.8 MB).

What each change was worth, in millions of cycles on one pinned core
(the best of three runs of the whole conversion, `cd` and `hires`;
instruction and cycle counts from `perf_event_open`, since they hold
still where wall time on this machine does not):

| Path | Before | After | flac | What changed |
|---|---|---|---|---|
| decode | 4,774 / 5,127 | 3,991 / 4,414 | | a Rice code with one shift; predictors undone in 32 bits and a term early |
| | | 3,938 / 4,349 | | CRC-16 sixteen bytes a step |
| | | 3,592 / 3,846 | 4,085 / 5,835 (`-d`) | MD5 from 6.0 to 4.8 cycles a byte |
| fast | 5,285 / 5,715 | 3,438 / 3,966 | | the residual written two codes a store; sums in 32-bit lanes; the MD5 and CRC above in part |
| | | 3,161 / 3,784 | | stereo pairing estimated from left and right alone |
| | | 2,767 / 3,395 | 3,811 / 4,379 (`-0`) | MD5 at 4.8 cycles a byte |
| balanced | 6,222 / 7,143 | 4,296 / 5,414 | | the same |
| | | 5,474 / 7,902 | 8,508 / 8,856 (`-5`) | the two cheapest pairings coded when close (size: -0.06%) |
| max | 19,675 / 20,681 | 16,877 / 17,864 | | the same |
| | | 17,515 / 19,449 | 21,184 / 23,424 (`-8`) | three predictors run, not two (size: six to nine recordings of ten no larger) |

With threads, by CPU seconds of the two serial threads for a 1.1 GB
16-bit input at fast: the thread that hashes 1.50 to 1.02, the thread
that reads and hands out blocks 0.98 to 0.91.

Where ours beats flac:

- **Every time row on one core**, by 1.10 to 1.53.
- **Size, 29 of 30 rows**: fast by 0.27 to 31.8% (3.7% in total),
  balanced by 0.002 to 0.78% (0.32%), max by 0.001 to 0.36% on nine
  (0.10%).
- **Seven of eight time rows on the performance cores**, by 1.05 to
  1.85.

Where it does not:

- **Max on the performance cores is a tie with `flac -8 -j 16`**: 1.05
  on `cd`, 0.96 on `hires` (FAIL), and 0.96 and 0.90 in the run before
  (when max still used sixteen coefficients at 96 kHz). One core is
  1.2 times flac; with sixteen workers ours are at 79% of the wall
  time each and flac's at 98%: ours starts sixteen workers beside the
  two serial threads on sixteen processors, flac sixteen threads in
  all, and the machine had five other jobs runnable. Not separated
  further.
- **Max is larger than `flac -8` on rock-16-44, by 1,452 bytes of 36
  MB (0.004%).** Every lever that was measured for max is in
  `DOCS/STATE.md`; none buys a tenth of a percent without doubling the
  time.
- **Memory on one core, every row**: 5.0 to 6.8 MB against 3.1 to 3.8.
  By mapping (`/proc/<pid>/smaps`), 4.6 MB of ours is file-backed
  pages, the program's code and tables and the C library's, before a
  sample is read (`sublime --version` is 3.3 MB, `flac --version`
  3.0); the encoder's own heap is under 1 MB. Nothing in the codec
  moves this row.
- **Memory with threads, six rows of eight**: fast at 8.7 and 11.9 MB
  against 6.1 and 6.4; the 96 kHz input at balanced and max (18.6 and
  19.7 against 12.4 and 12.7), where a block is twice as long and each
  of sixteen workers holds four channels of it, their residuals and
  the block in doubles; and decoding (5.2 against 3.1 and 3.4: the
  program again).

Our decoded WAVs were the same bytes as `flac -d`'s on both shapes.
Beside the harness: 285 FLACs from the reference encoder (15
recordings at 19 settings) decode to `flac -d`'s samples, and 45
encodes (the 15 at three efforts) pass `flac -t`, decode by `flac -d`
and by our decoder to the WAV's samples, and are the same bytes on one
thread and on sixteen.

### 2026-12-10, `feat/audio-core`, third run

| Target | Ours | flac | ffmpeg | Rust crates | Result |
|---|---|---|---|---|---|
| wav -> flac, fast, cd (211.3 MB), one core: throughput (MB/s of input) [cpu 8] | 202.0 | 260.1 (-0) | 154.9 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, cd, one core: peak memory (MB) | 5.3 | 3.2 (-0) | 70.9 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, cd (211.3 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 634.6 | 773.5 (-0 -j 16) | 215.8 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, cd, the performance cores: peak memory (MB) | 13.6 | 5.9 (-0 -j 16) | 70.6 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, balanced, cd (211.3 MB), one core: throughput (MB/s of input) [cpu 8] | 154.2 | 116.0 (-5) | 125.6 | 24.4 (flacenc) | PASS |
| wav -> flac, balanced, cd, one core: peak memory (MB) | 5.6 | 3.6 (-5) | 70.8 | 1843.8 (flacenc) | FAIL |
| wav -> flac, balanced, cd (211.3 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 535.6 | 589.5 (-5 -j 16) | 138.5 | 101.4 (flacenc) | FAIL |
| wav -> flac, balanced, cd, the performance cores: peak memory (MB) | 17.2 | 12.8 (-5 -j 16) | 69.2 | 1855.8 (flacenc) | FAIL |
| wav -> flac, max, cd (211.3 MB), one core: throughput (MB/s of input) [cpu 8] | 54.2 | 50.5 (-8) | 77.5 | n/a (one setting: see balanced) | PASS |
| wav -> flac, max, cd, one core: peak memory (MB) | 5.9 | 3.5 (-8) | 70.9 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, max, cd (211.3 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 381.5 | 369.0 (-8 -j 16) | 95.0 | n/a (one setting: see balanced) | PASS |
| wav -> flac, max, cd, the performance cores: peak memory (MB) | 25.8 | 12.6 (-8 -j 16) | 70.1 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, hires (277.9 MB), one core: throughput (MB/s of input) [cpu 8] | 241.9 | 277.6 (-0) | 177.6 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, hires, one core: peak memory (MB) | 5.4 | 3.2 (-0) | 73.3 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, hires (277.9 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 626.4 | 801.4 (-0 -j 16) | 285.5 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, hires, the performance cores: peak memory (MB) | 14.3 | 6.0 (-0 -j 16) | 72.1 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, balanced, hires (277.9 MB), one core: throughput (MB/s of input) [cpu 8] | 191.2 | 143.8 (-5) | 209.4 | 33.5 (flacenc) | PASS |
| wav -> flac, balanced, hires, one core: peak memory (MB) | 6.1 | 3.7 (-5) | 73.2 | 1674.5 (flacenc) | FAIL |
| wav -> flac, balanced, hires (277.9 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 578.4 | 586.6 (-5 -j 16) | 276.3 | 159.7 (flacenc) | FAIL |
| wav -> flac, balanced, hires, the performance cores: peak memory (MB) | 21.7 | 13.3 (-5 -j 16) | 72.4 | 1677.9 (flacenc) | FAIL |
| wav -> flac, max, hires (277.9 MB), one core: throughput (MB/s of input) [cpu 8] | 61.1 | 57.1 (-8) | 104.1 | n/a (one setting: see balanced) | PASS |
| wav -> flac, max, hires, one core: peak memory (MB) | 6.7 | 3.7 (-8) | 72.2 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, max, hires (277.9 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 423.3 | 498.4 (-8 -j 16) | 135.7 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, max, hires, the performance cores: peak memory (MB) | 34.3 | 13.4 (-8 -j 16) | 72.2 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, classical-16-44 (47.4 MB): size (% of the WAV) | 41.04 | 41.24 (-0) | 41.50 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, classical-16-44 (47.4 MB): size (% of the WAV) | 39.33 | 39.35 (-5) | 39.53 | 39.36 (flacenc) | PASS |
| wav -> flac, max, classical-16-44 (47.4 MB): size (% of the WAV) | 39.25 | 39.24 (-8) | 39.49 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, rock-16-44 (47.3 MB): size (% of the WAV) | 75.82 | 76.57 (-0) | 76.31 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, rock-16-44 (47.3 MB): size (% of the WAV) | 73.19 | 73.20 (-5) | 73.44 | 73.19 (flacenc) | PASS |
| wav -> flac, max, rock-16-44 (47.3 MB): size (% of the WAV) | 72.97 | 72.96 (-8) | 73.37 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, surf-16-44 (38.8 MB): size (% of the WAV) | 46.79 | 68.63 (-0) | 47.49 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, surf-16-44 (38.8 MB): size (% of the WAV) | 43.69 | 43.92 (-5) | 44.19 | 43.83 (flacenc) | PASS |
| wav -> flac, max, surf-16-44 (38.8 MB): size (% of the WAV) | 43.56 | 43.57 (-8) | 43.96 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, electronic-16-44 (28.5 MB): size (% of the WAV) | 65.58 | 69.09 (-0) | 66.47 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, electronic-16-44 (28.5 MB): size (% of the WAV) | 62.77 | 63.20 (-5) | 63.41 | 62.80 (flacenc) | PASS |
| wav -> flac, max, electronic-16-44 (28.5 MB): size (% of the WAV) | 62.16 | 62.17 (-8) | 62.89 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, jazz-16-44 (49.3 MB): size (% of the WAV) | 76.22 | 79.72 (-0) | 76.92 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, jazz-16-44 (49.3 MB): size (% of the WAV) | 70.40 | 70.89 (-5) | 71.02 | 70.57 (flacenc) | PASS |
| wav -> flac, max, jazz-16-44 (49.3 MB): size (% of the WAV) | 70.18 | 70.19 (-8) | 70.54 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, speech-16-44 (15.1 MB): size (% of the WAV) | 59.96 | 60.13 (-0) | 61.23 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, speech-16-44 (15.1 MB): size (% of the WAV) | 58.58 | 58.69 (-5) | 58.98 | 58.70 (flacenc) | PASS |
| wav -> flac, max, speech-16-44 (15.1 MB): size (% of the WAV) | 58.45 | 58.46 (-8) | 58.85 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, orchestra-24-48 (95.9 MB): size (% of the WAV) | 57.96 | 58.12 (-0) | 58.25 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, orchestra-24-48 (95.9 MB): size (% of the WAV) | 56.47 | 56.42 (-5) | 56.50 | 56.85 (flacenc) | FAIL |
| wav -> flac, max, orchestra-24-48 (95.9 MB): size (% of the WAV) | 56.40 | 56.40 (-8) | 56.50 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, rock-24-44 (80.6 MB): size (% of the WAV) | 62.86 | 65.39 (-0) | 63.08 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, rock-24-44 (80.6 MB): size (% of the WAV) | 62.20 | 62.22 (-5) | 62.28 | 62.30 (flacenc) | PASS |
| wav -> flac, max, rock-24-44 (80.6 MB): size (% of the WAV) | 62.15 | 62.15 (-8) | 62.25 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, piano-24-96 (164.5 MB): size (% of the WAV) | 48.27 | 48.48 (-0) | 48.37 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, piano-24-96 (164.5 MB): size (% of the WAV) | 45.59 | 45.82 (-5) | 45.84 | 45.77 (flacenc) | PASS |
| wav -> flac, max, piano-24-96 (164.5 MB): size (% of the WAV) | 45.52 | 45.69 (-8) | 45.65 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, live-rock-24-96 (113.3 MB): size (% of the WAV) | 46.90 | 47.08 (-0) | 47.50 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, live-rock-24-96 (113.3 MB): size (% of the WAV) | 44.77 | 44.88 (-5) | 45.39 | 57.03 (flacenc) | PASS |
| wav -> flac, max, live-rock-24-96 (113.3 MB): size (% of the WAV) | 44.75 | 44.82 (-8) | 45.33 | n/a (one setting: see balanced) | PASS |
| flac -> wav, cd (123.3 MB, 211.3 MB of samples), one core: throughput (MB/s of decoded samples) [cpu 8] | 196.3 | 236.6 (-d) | 188.3 | 179.0 (claxon), 215.5 (symphonia) | FAIL |
| flac -> wav, cd, one core: peak memory (MB) | 5.0 | 3.3 (-d) | 67.9 | 5.3 (claxon), 5.7 (symphonia) | FAIL |
| flac -> wav, cd (123.3 MB, 211.3 MB of samples), the performance cores: throughput (MB/s of decoded samples) [cpus 0-15] | 261.0 | 225.2 (-d) | 216.2 | 165.3 (claxon), 206.4 (symphonia) | PASS |
| flac -> wav, cd, the performance cores: peak memory (MB) | 5.1 | 3.0 (-d) | 66.8 | 5.2 (claxon), 5.6 (symphonia) | FAIL |
| flac -> wav, hires (126.3 MB, 277.9 MB of samples), one core: throughput (MB/s of decoded samples) [cpu 8] | 215.9 | 246.4 (-d) | 95.1 | 135.4 (claxon), 179.7 (symphonia) | FAIL |
| flac -> wav, hires, one core: peak memory (MB) | 5.3 | 3.3 (-d) | 68.2 | 5.9 (claxon), 5.9 (symphonia) | FAIL |
| flac -> wav, hires (126.3 MB, 277.9 MB of samples), the performance cores: throughput (MB/s of decoded samples) [cpus 0-15] | 374.9 | 262.6 (-d) | 196.9 | 185.5 (claxon), 203.7 (symphonia) | PASS |
| flac -> wav, hires, the performance cores: peak memory (MB) | 5.2 | 2.9 (-d) | 68.1 | 5.8 (claxon), 5.8 (symphonia) | FAIL |

pinning: cpus 0-15 (bench_pin=set); runs a command: three alternated rounds (each row names its cores: the fastest one, or the performance cores)
commit: 93bdea4
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

Load average 5.3 before the run and 10.9 after, with a spike past 150
on the 24 logical processors while the first `cd` rows were being
timed (another job on the machine). The commands of a row were
alternated, so the spike fell on all of them, but **every time row of
this block wants a rerun on a quiet machine** before a margin under a
tenth is believed: balanced on the performance cores (0.91 and 0.99 of
`flac -j 16`), max on the performance cores (1.03 and 0.85), max on
one core (1.07 on both shapes), and decode of `hires` on one core
(0.88). The size rows do not depend on the load.

Where ours beats flac:

- **Size, 25 of 30 rows.** Balanced is smaller than `flac -5` on nine
  of ten recordings, by 0.01 to 0.49 points of the WAV's size; fast is
  smaller than `flac -0` on all ten (by 0.16 to 21.8 points: `flac -0`
  codes left and right apart, and the surf recording, nearly mono,
  shows it); max is smaller than `flac -8` on six of ten.
- **Balanced on one core: 1.33 times `flac -5`** on both shapes (154.2
  against 116.0 MB/s, 191.2 against 143.8), with the smaller file.
- **Max on one core: 1.07 times `flac -8`** on both shapes (54.2
  against 50.5, 61.1 against 57.1).
- **Decode on the performance cores: 1.16 and 1.43 times `flac -d`**,
  which checks its MD5 on the thread that decodes; ours hashes on a
  second thread.
- Against the crates: about 6 times `flacenc` on one core, with a file
  no larger at two decimals on any recording (12 points smaller on
  the live one) and
  1/300 of its memory; faster than `claxon` everywhere, and than
  `symphonia` everywhere but `cd` on one core (196.3 against 215.5).

Where it does not:

- **Fast is slower than `flac -0`**: 0.78 and 0.87 on one core, 0.82
  and 0.78 on the performance cores. Ours does more (it picks a stereo pairing
  and searches the Rice partitions), but the pass line is `flac -0`
  and it fails.
- **Max is larger than `flac -8` on four recordings** (classical-16-44
  by 0.01 points, rock-16-44 by 0.01, orchestra-24-48 and rock-24-44 by
  less than 0.005), and balanced larger than `flac -5` on
  orchestra-24-48 by 0.05 points.
- **On the performance cores ours does not pass `flac -j 16`** at fast
  or balanced, or at max on `hires`: ours levels off near 600 MB/s,
  where one thread reads, unpacks, checks and hands out the blocks and
  one more takes the MD5.
- **Decode on one core is 0.83 and 0.88 of `flac -d`.** ffmpeg decodes
  `cd` on many threads faster than either in the first two runs (497
  and 604 MB/s); in this one it read 216.
- **Memory fails every row**: 5 to 7 MB against flac's 3 to 4 on one
  core, 14 to 34 against 6 to 13 with threads. Both are constant in
  the file's length (a 4.75 GiB WAV encodes in 22 MB and decodes in 6).

Our decoded WAVs were again the same bytes as `flac -d`'s.

### 2026-12-10, `feat/audio-core`, second run

| Target | Ours | flac | ffmpeg | Rust crates | Result |
|---|---|---|---|---|---|
| wav -> flac, fast, cd (211.3 MB), one core: throughput (MB/s of input) [cpu 8] | 171.8 | 254.4 (-0) | 160.0 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, cd, one core: peak memory (MB) | 5.4 | 3.3 (-0) | 71.0 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, cd (211.3 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 629.6 | 761.7 (-0 -j 16) | 202.6 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, cd, the performance cores: peak memory (MB) | 13.1 | 6.1 (-0 -j 16) | 70.6 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, balanced, cd (211.3 MB), one core: throughput (MB/s of input) [cpu 8] | 143.9 | 109.2 (-5) | 122.7 | 23.5 (flacenc) | PASS |
| wav -> flac, balanced, cd, one core: peak memory (MB) | 5.8 | 3.6 (-5) | 70.8 | 1852.6 (flacenc) | FAIL |
| wav -> flac, balanced, cd (211.3 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 579.8 | 773.5 (-5 -j 16) | 199.4 | 116.6 (flacenc) | FAIL |
| wav -> flac, balanced, cd, the performance cores: peak memory (MB) | 16.2 | 12.5 (-5 -j 16) | 71.4 | 1857.5 (flacenc) | FAIL |
| wav -> flac, max, cd (211.3 MB), one core: throughput (MB/s of input) [cpu 8] | 48.3 | 43.1 (-8) | 72.3 | n/a (one setting: see balanced) | PASS |
| wav -> flac, max, cd, one core: peak memory (MB) | 6.1 | 3.7 (-8) | 69.3 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, max, cd (211.3 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 381.2 | 364.3 (-8 -j 16) | 95.4 | n/a (one setting: see balanced) | PASS |
| wav -> flac, max, cd, the performance cores: peak memory (MB) | 24.3 | 12.9 (-8 -j 16) | 71.0 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, hires (277.9 MB), one core: throughput (MB/s of input) [cpu 8] | 259.1 | 298.4 (-0) | 217.2 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, hires, one core: peak memory (MB) | 5.1 | 3.4 (-0) | 72.5 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, hires (277.9 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 631.1 | 797.1 (-0 -j 16) | 291.7 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, hires, the performance cores: peak memory (MB) | 13.8 | 6.0 (-0 -j 16) | 72.9 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, balanced, hires (277.9 MB), one core: throughput (MB/s of input) [cpu 8] | 189.5 | 156.1 (-5) | 219.7 | 34.7 (flacenc) | PASS |
| wav -> flac, balanced, hires, one core: peak memory (MB) | 5.8 | 3.7 (-5) | 73.0 | 1671.2 (flacenc) | FAIL |
| wav -> flac, balanced, hires (277.9 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 460.3 | 608.3 (-5 -j 16) | 162.1 | 115.0 (flacenc) | FAIL |
| wav -> flac, balanced, hires, the performance cores: peak memory (MB) | 25.4 | 13.8 (-5 -j 16) | 72.2 | 1676.7 (flacenc) | FAIL |
| wav -> flac, max, hires (277.9 MB), one core: throughput (MB/s of input) [cpu 8] | 45.8 | 51.9 (-8) | 68.9 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, max, hires, one core: peak memory (MB) | 6.9 | 3.8 (-8) | 73.6 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, max, hires (277.9 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 496.6 | 479.0 (-8 -j 16) | 139.1 | n/a (one setting: see balanced) | PASS |
| wav -> flac, max, hires, the performance cores: peak memory (MB) | 32.3 | 13.4 (-8 -j 16) | 72.6 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, classical-16-44 (47.4 MB): size (% of the WAV) | 41.04 | 41.24 (-0) | 41.50 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, classical-16-44 (47.4 MB): size (% of the WAV) | 39.33 | 39.35 (-5) | 39.53 | 39.36 (flacenc) | PASS |
| wav -> flac, max, classical-16-44 (47.4 MB): size (% of the WAV) | 39.24 | 39.24 (-8) | 39.49 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, rock-16-44 (47.3 MB): size (% of the WAV) | 75.82 | 76.57 (-0) | 76.31 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, rock-16-44 (47.3 MB): size (% of the WAV) | 73.19 | 73.20 (-5) | 73.44 | 73.19 (flacenc) | PASS |
| wav -> flac, max, rock-16-44 (47.3 MB): size (% of the WAV) | 72.97 | 72.96 (-8) | 73.37 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, surf-16-44 (38.8 MB): size (% of the WAV) | 46.79 | 68.63 (-0) | 47.49 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, surf-16-44 (38.8 MB): size (% of the WAV) | 43.69 | 43.92 (-5) | 44.19 | 43.83 (flacenc) | PASS |
| wav -> flac, max, surf-16-44 (38.8 MB): size (% of the WAV) | 43.56 | 43.57 (-8) | 43.96 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, electronic-16-44 (28.5 MB): size (% of the WAV) | 65.58 | 69.09 (-0) | 66.47 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, electronic-16-44 (28.5 MB): size (% of the WAV) | 62.77 | 63.20 (-5) | 63.41 | 62.80 (flacenc) | PASS |
| wav -> flac, max, electronic-16-44 (28.5 MB): size (% of the WAV) | 62.20 | 62.17 (-8) | 62.89 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, jazz-16-44 (49.3 MB): size (% of the WAV) | 76.22 | 79.72 (-0) | 76.92 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, jazz-16-44 (49.3 MB): size (% of the WAV) | 70.40 | 70.89 (-5) | 71.02 | 70.57 (flacenc) | PASS |
| wav -> flac, max, jazz-16-44 (49.3 MB): size (% of the WAV) | 70.19 | 70.19 (-8) | 70.54 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, speech-16-44 (15.1 MB): size (% of the WAV) | 59.96 | 60.13 (-0) | 61.23 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, speech-16-44 (15.1 MB): size (% of the WAV) | 58.58 | 58.69 (-5) | 58.98 | 58.69 (flacenc) | PASS |
| wav -> flac, max, speech-16-44 (15.1 MB): size (% of the WAV) | 58.45 | 58.46 (-8) | 58.85 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, orchestra-24-48 (95.9 MB): size (% of the WAV) | 57.96 | 58.12 (-0) | 58.25 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, orchestra-24-48 (95.9 MB): size (% of the WAV) | 56.47 | 56.42 (-5) | 56.50 | 56.85 (flacenc) | FAIL |
| wav -> flac, max, orchestra-24-48 (95.9 MB): size (% of the WAV) | 56.40 | 56.40 (-8) | 56.50 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, rock-24-44 (80.6 MB): size (% of the WAV) | 62.86 | 65.39 (-0) | 63.08 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, rock-24-44 (80.6 MB): size (% of the WAV) | 62.20 | 62.22 (-5) | 62.28 | 62.30 (flacenc) | PASS |
| wav -> flac, max, rock-24-44 (80.6 MB): size (% of the WAV) | 62.15 | 62.15 (-8) | 62.25 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, piano-24-96 (164.5 MB): size (% of the WAV) | 48.27 | 48.48 (-0) | 48.37 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, piano-24-96 (164.5 MB): size (% of the WAV) | 45.59 | 45.82 (-5) | 45.84 | 45.77 (flacenc) | PASS |
| wav -> flac, max, piano-24-96 (164.5 MB): size (% of the WAV) | 45.52 | 45.69 (-8) | 45.65 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, live-rock-24-96 (113.3 MB): size (% of the WAV) | 46.90 | 47.08 (-0) | 47.50 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, live-rock-24-96 (113.3 MB): size (% of the WAV) | 44.77 | 44.88 (-5) | 45.39 | 57.03 (flacenc) | PASS |
| wav -> flac, max, live-rock-24-96 (113.3 MB): size (% of the WAV) | 44.75 | 44.82 (-8) | 45.33 | n/a (one setting: see balanced) | PASS |
| flac -> wav, cd (123.3 MB, 211.3 MB of samples), one core: throughput (MB/s of decoded samples) [cpu 8] | 197.8 | 239.3 (-d) | 133.9 | 182.3 (claxon), 224.1 (symphonia) | FAIL |
| flac -> wav, cd, one core: peak memory (MB) | 5.3 | 3.1 (-d) | 68.1 | 6.2 (claxon), 6.3 (symphonia) | FAIL |
| flac -> wav, cd (123.3 MB, 211.3 MB of samples), the performance cores: throughput (MB/s of decoded samples) [cpus 0-15] | 282.9 | 238.3 (-d) | 603.6 | 184.1 (claxon), 225.2 (symphonia) | PASS |
| flac -> wav, cd, the performance cores: peak memory (MB) | 4.5 | 3.1 (-d) | 68.4 | 5.5 (claxon), 5.7 (symphonia) | FAIL |
| flac -> wav, hires (126.3 MB, 277.9 MB of samples), one core: throughput (MB/s of decoded samples) [cpu 8] | 253.8 | 272.7 (-d) | 240.6 | 205.0 (claxon), 238.7 (symphonia) | FAIL |
| flac -> wav, hires, one core: peak memory (MB) | 4.9 | 3.2 (-d) | 69.1 | 5.9 (claxon), 6.0 (symphonia) | FAIL |
| flac -> wav, hires (126.3 MB, 277.9 MB of samples), the performance cores: throughput (MB/s of decoded samples) [cpus 0-15] | 383.6 | 243.1 (-d) | 145.8 | 184.5 (claxon), 235.1 (symphonia) | PASS |
| flac -> wav, hires, the performance cores: peak memory (MB) | 5.2 | 2.9 (-d) | 67.6 | 5.5 (claxon), 5.6 (symphonia) | FAIL |

pinning: cpus 0-15 (bench_pin=set); runs a command: three alternated rounds (each row names its cores: the fastest one, or the performance cores)
commit: 5329519
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

Load average 9.3 before the run and 24.9 after, on 24 logical
processors: the machine was busier than in the first run, and the
rates of this block are the least trustworthy of the three (max on
`hires` on one core read 45.8 MB/s here against 53.5 before a change
that made it faster).

- Memory on the performance cores is 13 to 32 MB (137 to 154 before
  the fix).
- Max passes on speed where it failed: 48.3 against 43.1 MB/s on `cd`
  on one core, and on both shapes on the performance cores.
- **A size regression, found by the size rows**: max on
  electronic-16-44 went from 62.08% to 62.20% and now loses to
  `flac -8` (62.17%); max on orchestra-24-48 flipped too. The cause is
  the stereo pairing: this commit trusted a cheap estimate for which
  two channels to code with all nine fits, and coded the other two
  with one, so they looked dearer than they were and the estimate's
  pairing was never overturned. Changed in 93bdea4: all four channels
  are coded with one fit, on an equal footing, the pairings are
  compared by coded size, and the two channels of the cheapest are
  then coded thoroughly (the third run).

### 2026-12-10, `feat/audio-core`, first run

| Target | Ours | flac | ffmpeg | Rust crates | Result |
|---|---|---|---|---|---|
| wav -> flac, fast, cd (211.3 MB), one core: throughput (MB/s of input) [cpu 8] | 206.9 | 261.6 (-0) | 150.8 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, cd, one core: peak memory (MB) | 5.0 | 3.2 (-0) | 70.8 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, cd (211.3 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 615.6 | 802.8 (-0 -j 16) | 217.2 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, cd, the performance cores: peak memory (MB) | 142.2 | 6.1 (-0 -j 16) | 71.0 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, balanced, cd (211.3 MB), one core: throughput (MB/s of input) [cpu 8] | 165.9 | 125.1 (-5) | 174.8 | 24.8 (flacenc) | PASS |
| wav -> flac, balanced, cd, one core: peak memory (MB) | 5.6 | 3.6 (-5) | 71.2 | 1853.4 (flacenc) | FAIL |
| wav -> flac, balanced, cd (211.3 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 594.4 | 738.5 (-5 -j 16) | 192.3 | 108.0 (flacenc) | FAIL |
| wav -> flac, balanced, cd, the performance cores: peak memory (MB) | 137.5 | 13.0 (-5 -j 16) | 69.5 | 1856.8 (flacenc) | FAIL |
| wav -> flac, max, cd (211.3 MB), one core: throughput (MB/s of input) [cpu 8] | 31.9 | 46.1 (-8) | 76.0 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, max, cd, one core: peak memory (MB) | 5.7 | 3.9 (-8) | 70.4 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, max, cd (211.3 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 259.4 | 327.1 (-8 -j 16) | 88.2 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, max, cd, the performance cores: peak memory (MB) | 142.3 | 12.9 (-8 -j 16) | 68.9 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, hires (277.9 MB), one core: throughput (MB/s of input) [cpu 8] | 236.7 | 256.4 (-0) | 191.6 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, hires, one core: peak memory (MB) | 5.0 | 3.4 (-0) | 71.4 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, hires (277.9 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 481.7 | 620.5 (-0 -j 16) | 220.0 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, hires, the performance cores: peak memory (MB) | 145.3 | 6.4 (-0 -j 16) | 70.3 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, balanced, hires (277.9 MB), one core: throughput (MB/s of input) [cpu 8] | 165.5 | 140.5 (-5) | 191.9 | 31.4 (flacenc) | PASS |
| wav -> flac, balanced, hires, one core: peak memory (MB) | 6.2 | 3.6 (-5) | 72.8 | 1670.9 (flacenc) | FAIL |
| wav -> flac, balanced, hires (277.9 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 531.0 | 732.8 (-5 -j 16) | 231.7 | 146.4 (flacenc) | FAIL |
| wav -> flac, balanced, hires, the performance cores: peak memory (MB) | 144.4 | 13.7 (-5 -j 16) | 73.4 | 1676.9 (flacenc) | FAIL |
| wav -> flac, max, hires (277.9 MB), one core: throughput (MB/s of input) [cpu 8] | 53.5 | 54.3 (-8) | 115.8 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, max, hires, one core: peak memory (MB) | 6.6 | 3.9 (-8) | 73.2 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, max, hires (277.9 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 343.4 | 361.7 (-8 -j 16) | 119.8 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, max, hires, the performance cores: peak memory (MB) | 154.2 | 14.2 (-8 -j 16) | 71.8 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, classical-16-44 (47.4 MB): size (% of the WAV) | 41.04 | 41.24 (-0) | 41.50 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, classical-16-44 (47.4 MB): size (% of the WAV) | 39.33 | 39.35 (-5) | 39.53 | 39.36 (flacenc) | PASS |
| wav -> flac, max, classical-16-44 (47.4 MB): size (% of the WAV) | 39.24 | 39.24 (-8) | 39.49 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, rock-16-44 (47.3 MB): size (% of the WAV) | 75.82 | 76.57 (-0) | 76.31 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, rock-16-44 (47.3 MB): size (% of the WAV) | 73.19 | 73.20 (-5) | 73.44 | 73.19 (flacenc) | PASS |
| wav -> flac, max, rock-16-44 (47.3 MB): size (% of the WAV) | 72.96 | 72.96 (-8) | 73.37 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, surf-16-44 (38.8 MB): size (% of the WAV) | 46.79 | 68.63 (-0) | 47.49 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, surf-16-44 (38.8 MB): size (% of the WAV) | 43.69 | 43.92 (-5) | 44.19 | 43.83 (flacenc) | PASS |
| wav -> flac, max, surf-16-44 (38.8 MB): size (% of the WAV) | 43.56 | 43.57 (-8) | 43.96 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, electronic-16-44 (28.5 MB): size (% of the WAV) | 65.58 | 69.09 (-0) | 66.47 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, electronic-16-44 (28.5 MB): size (% of the WAV) | 62.77 | 63.20 (-5) | 63.41 | 62.80 (flacenc) | PASS |
| wav -> flac, max, electronic-16-44 (28.5 MB): size (% of the WAV) | 62.08 | 62.17 (-8) | 62.89 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, jazz-16-44 (49.3 MB): size (% of the WAV) | 76.22 | 79.72 (-0) | 76.92 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, jazz-16-44 (49.3 MB): size (% of the WAV) | 70.40 | 70.89 (-5) | 71.02 | 70.57 (flacenc) | PASS |
| wav -> flac, max, jazz-16-44 (49.3 MB): size (% of the WAV) | 70.18 | 70.19 (-8) | 70.54 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, speech-16-44 (15.1 MB): size (% of the WAV) | 59.96 | 60.13 (-0) | 61.23 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, speech-16-44 (15.1 MB): size (% of the WAV) | 58.58 | 58.69 (-5) | 58.98 | 58.70 (flacenc) | PASS |
| wav -> flac, max, speech-16-44 (15.1 MB): size (% of the WAV) | 58.45 | 58.46 (-8) | 58.85 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, orchestra-24-48 (95.9 MB): size (% of the WAV) | 57.96 | 58.12 (-0) | 58.25 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, orchestra-24-48 (95.9 MB): size (% of the WAV) | 56.47 | 56.42 (-5) | 56.50 | 56.85 (flacenc) | FAIL |
| wav -> flac, max, orchestra-24-48 (95.9 MB): size (% of the WAV) | 56.40 | 56.40 (-8) | 56.50 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, rock-24-44 (80.6 MB): size (% of the WAV) | 62.86 | 65.39 (-0) | 63.08 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, rock-24-44 (80.6 MB): size (% of the WAV) | 62.20 | 62.22 (-5) | 62.28 | 62.30 (flacenc) | PASS |
| wav -> flac, max, rock-24-44 (80.6 MB): size (% of the WAV) | 62.15 | 62.15 (-8) | 62.25 | n/a (one setting: see balanced) | FAIL |
| wav -> flac, fast, piano-24-96 (164.5 MB): size (% of the WAV) | 48.27 | 48.48 (-0) | 48.37 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, piano-24-96 (164.5 MB): size (% of the WAV) | 45.59 | 45.82 (-5) | 45.84 | 45.77 (flacenc) | PASS |
| wav -> flac, max, piano-24-96 (164.5 MB): size (% of the WAV) | 45.52 | 45.69 (-8) | 45.65 | n/a (one setting: see balanced) | PASS |
| wav -> flac, fast, live-rock-24-96 (113.3 MB): size (% of the WAV) | 46.90 | 47.08 (-0) | 47.50 | n/a (one setting: see balanced) | PASS |
| wav -> flac, balanced, live-rock-24-96 (113.3 MB): size (% of the WAV) | 44.77 | 44.88 (-5) | 45.39 | 57.03 (flacenc) | PASS |
| wav -> flac, max, live-rock-24-96 (113.3 MB): size (% of the WAV) | 44.75 | 44.82 (-8) | 45.33 | n/a (one setting: see balanced) | PASS |
| flac -> wav, cd (123.3 MB, 211.3 MB of samples), one core: throughput (MB/s of decoded samples) [cpu 8] | 194.5 | 240.5 (-d) | 193.4 | 170.4 (claxon), 227.8 (symphonia) | FAIL |
| flac -> wav, cd, one core: peak memory (MB) | 5.1 | 3.3 (-d) | 68.2 | 5.6 (claxon), 5.6 (symphonia) | FAIL |
| flac -> wav, cd (123.3 MB, 211.3 MB of samples), the performance cores: throughput (MB/s of decoded samples) [cpus 0-15] | 274.7 | 210.3 (-d) | 496.6 | 180.3 (claxon), 227.8 (symphonia) | PASS |
| flac -> wav, cd, the performance cores: peak memory (MB) | 5.9 | 3.2 (-d) | 68.1 | 5.5 (claxon), 5.5 (symphonia) | FAIL |
| flac -> wav, hires (126.3 MB, 277.9 MB of samples), one core: throughput (MB/s of decoded samples) [cpu 8] | 213.9 | 213.3 (-d) | 206.9 | 174.1 (claxon), 173.6 (symphonia) | PASS |
| flac -> wav, hires, one core: peak memory (MB) | 5.0 | 3.2 (-d) | 68.2 | 5.5 (claxon), 5.9 (symphonia) | FAIL |
| flac -> wav, hires (126.3 MB, 277.9 MB of samples), the performance cores: throughput (MB/s of decoded samples) [cpus 0-15] | 356.8 | 187.9 (-d) | 243.3 | 164.9 (claxon), 183.1 (symphonia) | PASS |
| flac -> wav, hires, the performance cores: peak memory (MB) | 5.4 | 3.3 (-d) | 67.9 | 5.5 (claxon), 5.6 (symphonia) | FAIL |

pinning: cpus 0-15 (bench_pin=set); runs a command: 3, or 9 when it takes under 0.1 s
commit: c73473e
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

Load average 5.5 before the run and 12.2 after: other builds were
running on the machine throughout. The footer line this run printed
said "runs a command: 3, or 9 when it takes under 0.1 s", the harness's
default; the rows were three alternated rounds, as the second run's
footer says.

What this run found, and what was changed before the second:

- **Memory on the performance cores, 137 to 154 MB against flac's 6 to
  14.** A fault, not a cost: the frame pool kept the buffer of every
  frame it had written instead of handing it back to a worker, so the
  whole output was held. Fixed in 5329519 (13 to 27 MB on a 49 MB
  input when tried by hand).
- **Max on one core at 0.69 of `flac -8` on the 16-bit input (31.9
  against 46.1 MB/s).** Max coded all four stereo channels with all
  nine fits. In 5329519 it codes the two channels of the pairing an
  estimate expects with nine fits and the other two with one, compares
  the pairings, and codes again whichever channel won without having
  been coded thoroughly; and it searches Rice partitions to order 6,
  not 8 (ten bytes of a 36 MB file).
- **The size rows that fail are all within 0.01% but one**: max on
  classical-16-44, rock-16-44 and rock-24-44 lose to `flac -8` by a
  few kilobytes, and balanced on orchestra-24-48 loses to `flac -5` by
  0.08%. The other 26 of 30 pass.
- Our decoded WAVs were the same bytes as `flac -d`'s on both shapes
  (the script compares them).

## Conclusions

- **On one core ours is ahead of `flac` on every row that is timed**,
  at every effort and in decoding, by a tenth to a half, and its files
  are no larger on 29 of 30 rows. What was behind in the first
  milestone (fast at 0.8, decode at 0.85) was not a matter of design:
  the MD5 of the samples, a third of both, ran at 6.0 cycles a byte
  where the algorithm allows 4.5 (the compiler ordered each step's
  additions badly); the Rice decoder took three shifts a code; the
  encoder's sums fell out of vector lanes for being 64-bit; and the
  residual was written with a branch a code.
- **Balanced is still the result to keep**: smaller than `flac -5` on
  all ten recordings and 1.1 to 1.5 times its speed on one core. It
  spends a quarter to a half more time than it did to settle the
  stereo pairing by coding both candidates when the estimate has them
  close, which is where its one losing size row went.
- **Max ties `flac -8` on size and that is the format, not the
  encoder.** 0.10% smaller in total, larger on one recording by 0.004%,
  1.2 times its speed on one core. Everything that might have opened a
  gap was measured (`DOCS/STATE.md`): more predictors run, longer
  predictors, finer Rice partitions, every stereo channel coded in
  full, predictors refitted by reweighted least squares, other block
  sizes, and blocks of several sizes in one stream. The largest, the
  last, is 0.14% for three times the time. At one block size and
  twelve coefficients the reference encoder's best is within 0.15% of
  what there is to have, so no effort above max is offered.
- **Threads: ahead at fast and balanced (1.2 times `flac -j 16`), a
  tie at max.** The ceiling is the MD5, one thread at 4.8 cycles a
  byte, about 1 GB/s; fast and balanced now run at 980 to 1,010 MB/s
  against flac's 810 to 845.
- **Memory is what still fails throughout on one core, and it is the
  program, not the codec**: 4.6 MB of the 5 to 7 are the binary's and
  the C library's pages. With threads it passes where blocks are 4096
  samples and the effort is balanced or max, and fails at fast (8.7 MB
  against 6.1) and at 96 kHz (19 against 13).
- **Not justified by these numbers**: any claim about music in
  general. Ten recordings, one machine with other work on it, and at
  max margins of thousandths of a percent on size: ours and flac's
  best are the same size to within what a different record collection
  would move.
- Tech debt (`STATE.md`): max on the performance cores (a tie that
  reads as a loss on the 96 kHz input), the one max size row, memory
  with threads at fast and at 96 kHz, and a rerun of every time row on
  a quiet machine.
