# How fast an MP3 decoder can be

**Latest** (2026-12-20, `perf/mp3-decode`): the decoder writes WAV at
302.9 MB/s on one performance core of an i7-13700K, 2.66 times
1.5.0's; the work that cannot be removed bounds one core at about 1.2 to
1.7 GB/s with the x86-64 baseline's 4-lane SIMD (about 3.5 GB/s if the
build could assume AVX2 and FMA), so a hundredfold on one core (9.3 to
11.4 GB/s) is out of reach by 5.5 to 9.5 times whatever the code; frame
by frame on every core the bound is about 13 to 19 GB/s, and the
command line now decodes that way, at 1.27 GB/s.

## Purpose

The question was a decoder a hundred times as fast, or the proof that
it cannot be. This is the arithmetic that cannot be removed, the
bytes that must be written, what they allow on this machine, and how far
the decoder is from it.

## The machine

Intel Core i7-13700K: 8 performance cores (Golden Cove, 5.3 GHz, two
threads each) and 8 efficiency cores (Gracemont, 4.2 GHz). A
performance core issues three vector floating-point operations a cycle
(two multipliers, two adders, one shared), 4 lanes of `f32` with SSE
(the x86-64 baseline Sublime is built for) and 8 with AVX2; with FMA a
multiply and an add are one operation. A load from L1 takes 5 cycles.
Measured here (`numpy` filling an array, one process a core): one core
writes 14 GB/s to memory (49 GB/s while the array fits L2 and L3), all
cores together 40 to 44 GB/s.

## The work for one output sample

Counted on the benchmark's file (`rock-1644` at LAME's `-V2`, 4 min 41 s
of 44.1 kHz stereo: 6.9 MB of MP3, 24,784,200 samples, 49.6 MB of WAV)
and on the algorithms in the decoder:

| Stage | Per output sample | Notes |
|---|---|---|
| Bitstream | 2.22 bits | 196 kb/s over 88,200 samples a second |
| Huffman decoding | 0.34 codes | 7,770,715 pairs (1,498,110 in tables with escapes, 309,196 escaping; 258,722 needing a second lookup) and 757,413 quadruples. Each code is a table lookup whose length must be known before the next can start |
| Requantisation | 1 multiply | `|x|^(4/3)` from a table, times the band's gain |
| Mid/side stereo | 1 add | half a sum and half a difference |
| Alias reduction | 2.6 operations | 8 butterflies at each of 31 subband edges a granule |
| Inverse transform (IMDCT, 36 points) | 15.7 operations | ours: a 9-point complex FFT with turns before and after (228 for 18 samples) and the window and overlap (54); the fewest known, about 11 (two 9-point cosine transforms of about 40 each, and the turns) |
| Synthesis: 32-point DCT | 9 operations | Lee's halving: 80 multiplies, 209 adds for 32 samples, about the fewest known |
| Synthesis: window | 32 operations | 16 multiply-adds: a 512-tap window decimated by 32. No algorithm does fewer for this filter bank |
| To 16 bits | about 6 operations | round, clip, narrow; one multiply for floats |
| Output | 2 bytes (4 as `f32`) | |
| **Total** | **about 67 operations and 0.34 codes** | the best known algorithms throughout: about 63 |

## What that allows

These bounds are a model's: each stage's operations at the machine's
issue rate and nothing else, no loads, stores, shuffles or branches,
so a real decoder stays well short of them.

**One performance core, SSE (the baseline):** 67 operations at 4 lanes
and 3 a cycle is 5.6 cycles a sample if every operation were in a full
vector, which the stages between the transforms are not. The codes are
a chain: each lookup's length decides where the next begins, 8 to 9
cycles a code here (a 5-cycle load and the shifts), 2.9 to 3.1 cycles a
sample on one chain; a decoder could follow the four granule-channels of
a frame as four chains at once (`part2_3_length` says where each
starts), about 1 cycle a sample. So **6.5 to 8.7 cycles a sample: 610 to
820 million samples a second at 5.3 GHz, 1.2 to 1.7 GB/s of 16-bit
WAV.** Writing it is not the limit (14 GB/s).

**With AVX2 and FMA** (a build for newer machines only, which Sublime is
not): the window's 16 multiply-adds are 2 operations of 8 lanes, and
the whole about 2 cycles a sample; with the codes, about 3. **About 1.8
billion samples a second, 3.5 GB/s.** Even the window alone, perfectly
vectorised, takes 1 cycle a sample: 10.6 GB/s, the hundredfold, with
nothing else done.

**Every core, frame by frame.** The bit reservoir does not tie a frame
to the frames before it the way it seems to: it ties its *bytes* to
theirs (at most 511 back), and the bytes are in the file. What does tie
a frame to the one before is the decoder's state: the inverse
transform's overlap (one granule back) and the synthesis filter's 16
steps (less than one granule of 18). A decoder that starts at frame `k`,
is handed the data of the frames before (without decoding them), and
decodes the last granule before `k` (one frame of MPEG-1, two of
MPEG-2) holds exactly what a decoder from the start holds: every
sample after is the same to the bit (`tests` in `io::mp3::reader`, every
LAME and conformance stream cut in stretches of 2, 3 and 5 frames). So
a file decodes in stretches on every core, at the cost of one frame in
each stretch's 64 decoded twice (1.6%). Eight performance cores and
eight efficiency cores (about 40% of one each) make about 11 performance
cores: **13 to 19 GB/s with SSE, near the memory's 40 GB/s with AVX2.**
The samples then go in order to one writer, which turns them to 16 bits
and copies them into the file: one core's work at 3 to 5 GB/s, unless
the writing is split too.

## Where the decoder stands

| | Cycles a sample (user, one core) | MB/s of WAV, one core | Of the SSE bound |
|---|---|---|---|
| 1.5.0 | 86.7 | 113.8 | 8 to 10% |
| this branch | 28.9 | 302.9 | 22 to 30% |
| minimp3 (hand-written SSE) | 32.8 | 228.5 | |
| mpg123 (hand-written AVX) | 37.2 | 209.6 | |

Where the cycles go now (a sampling profile of the command line on one
core, the hour's MP3 of `decode-audio-wasm.md`, 3,570 samples):
Huffman decoding 32%, the synthesis window 20%, the inverse transforms
with alias reduction and the turns between rows and columns 12%, the
synthesis's cosine transform 6%, turning the samples to 16 bits and
writing them 12%, and the rest (requantisation, stereo, scalefactors,
side information, finding frames) 18%. On the song the Huffman decoder
takes about 22 cycles a code where the chain allows 8 or 9: a mispredicted branch
now and then (a second lookup for 3% of the codes, an escape for 4% of
those in tables with escapes, the refill of the word of bits) costs as
much as several codes. The window is within a factor of two of its
4-lane bound.

## A hundred times

1.5.0 wrote 92.7 to 113.8 MB/s on one core (the first run of
`mp3-wav.md` and this one); a hundredfold is 9.3 to 11.4 GB/s.

- **One core: impossible.** The bound is 1.2 to 1.7 GB/s for this build
  (5.5 to 9.5 times short of a hundredfold), 3.5 GB/s with AVX2 and FMA
  (about 3 times short). The window alone, at AVX2's best, uses the whole budget.
- **Every core: within the bound, not within reach.** 13 to 19 GB/s
  with SSE: a hundredfold would take every core at 60 to 80% of its own
  bound and a writer that keeps up. Measured: eight threads write the
  hour's WAV at 1.27 GB/s (0.50 s, 15 times 1.5.0's 7.65 s on one
  core), 3.5 times one core of this branch; the one thread that rounds
  the samples to 16 bits and writes them in order is the limit (13% of
  the work on one core), not the decoding threads.
- **What was gained**: 2.66 times on one core (8.01 G instructions to
  2.57 G, 87 cycles a sample to 29), 15 times with every core on a long
  file. The rest of a hundredfold is not there to take: one core would
  have to run 3 to 4 times past the arithmetic's bound, and every core
  together would have to come within 60 to 80% of theirs with a writer
  shared out across threads too.
