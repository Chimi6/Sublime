# Ogg Vorbis and Opus -> WAV

**Latest** (2026-12-19, `perf/audio-decode`: on 9 min 38 s of music, on
one core, Opus to WAV in 0.96 s against opusdec's 1.04 at 128 kbit/s
(CELT, 1.08x) and 0.83 against 1.02 at 24 kbit/s (SILK and hybrid,
1.23x), and Vorbis in 0.44 against oggdec's 0.70 (1.59x); 6.4 to 6.7 MB
of memory, where 1.5.0 held the whole WAV (200 to 218 MB). First run,
`feat/vorbis-opus-decode`: Opus 0.73x and 0.83x, Vorbis 1.31x.)

## Purpose

The decoders of `io::vorbis` and `io::opus` (`DOCS/formats/vorbis.md`,
`opus.md`), through the whole conversion `sublime convert x.ogg x.wav`.
Correctness is the tests' (`tests/vorbis_decode.rs`,
`tests/opus_decode.rs`, `tests/opus_vectors.rs`); this is time and
memory.

## Reference

libvorbis 1.3 through `oggdec` and through ffmpeg (`-c:a libvorbis`);
libopus 1.6 through `opusdec` (opus-tools 0.2) and through ffmpeg
(`-c:a libopus`); ffmpeg 8's own Vorbis and Opus decoders.

## Inputs

The six 16-bit 44.1 kHz recordings of the audio corpus
(`bench/pairs/audio-corpus.bash`; `classical-chamber`, `classical-piano`,
`electronic`, `jazz`, `rock`, `rock-surf`) joined over and over:
ffmpeg's concatenation stopped at 9 min 38 s (577.96 s), 97 MB of
16-bit WAV. Encoded by `oggenc -q 5` (11 MB), `opusenc --bitrate 128
--music` (10 MB, CELT frames) and `opusenc --bitrate 24 --speech` (2 MB,
SILK and hybrid frames).

## Method

`bash bench/pairs/ogg-wav.bash <recordings> <sublime> [scratch]`. Three
runs of each decoder, the median; each run pinned by `taskset` to one
performance core (CPU 2); wall clock of the whole process and its peak
resident size from GNU `time`. Every decoder writes a WAV of 32-bit
floats (ours, opusdec `--float`, ffmpeg `pcm_f32le`) but oggdec, which
writes 16-bit integers (half the bytes, and its own rounding).

**Pass line.** The reference library's own tool: oggdec for Vorbis,
opusdec for Opus.

## Constraints

- One machine, other work running on it (load average 2.4 to 3.0).
- One piece of music at one quality a codec.
- No vector kernels: our transforms and filters are plain loops;
  libopus has SSE and AVX paths.

## Results

### 2026-12-19, `feat/vorbis-opus-decode` at e29bb1b, first run

Machine: Intel Core i7-13700K, Linux, rustc 1.100.1.

| Decoder (9 min 38 s of music) | Wall time | Speed (x real time) | Peak memory |
|---|---|---|---|
| **Vorbis q5** (11 MB) | | | |
| ours | 0.49 s | 1180x | 200.6 MB |
| oggdec (libvorbis, 16-bit) | 0.64 s | 903x | 3.0 MB |
| ffmpeg -c:a libvorbis | 1.12 s | 516x | 70.4 MB |
| ffmpeg (own decoder) | 0.67 s | 863x | 70.0 MB |
| **opus-128k** (10 MB) | | | |
| ours | 1.50 s | 385x | 217.8 MB |
| opusdec (libopus) | 1.10 s | 525x | 4.4 MB |
| ffmpeg -c:a libopus | 1.64 s | 352x | 69.9 MB |
| ffmpeg (own decoder) | 1.21 s | 478x | 70.5 MB |
| **opus-24k-speech** (2 MB) | | | |
| ours | 1.27 s | 455x | 217.6 MB |
| opusdec (libopus) | 1.05 s | 550x | 4.7 MB |
| ffmpeg -c:a libopus | 1.57 s | 368x | 69.4 MB |
| ffmpeg (own decoder) | 1.13 s | 511x | 69.1 MB |

| Target | Ours | Pass line | Result |
|---|---|---|---|
| ogg (Vorbis q5) -> wav: time | 0.49 s | 0.64 s (oggdec) | PASS (1.31x) |
| opus (128 kbit/s, CELT) -> wav: time | 1.50 s | 1.10 s (opusdec) | FAIL (0.73x) |
| opus (24 kbit/s, SILK and hybrid) -> wav: time | 1.27 s | 1.05 s (opusdec) | FAIL (0.83x) |
| any -> wav: peak memory | 200 to 218 MB | 3.0 to 4.7 MB | FAIL: the WAV is held whole |

### 2026-12-19, `perf/audio-decode`, the WAV written as it arrives

Machine: Intel Core i7-13700K, Linux, rustc 1.100.1, load average 2.9 to
3.3. The same three files; ours before (1.5.0 at 04a241a) and after the
WAV writer's change, three runs each, the median, pinned to core 2.

| Ours, to WAV | Before: time | Before: peak memory | After: time | After: peak memory |
|---|---|---|---|---|
| Vorbis q5 | 0.61 s | 205.4 MB | 0.61 s | 6.7 MB |
| opus-128k | 1.70 s | 222.9 MB | 1.60 s | 6.5 MB |
| opus-24k-speech | 1.41 s | 222.9 MB | 1.30 s | 6.5 MB |

The output files are byte for byte the same. The memory line passes
(oggdec 3.0 MB and opusdec 4.4 to 4.7 MB are below it, ffmpeg's 70 MB
above); what is left is the process and its tables.

### 2026-12-19, `perf/audio-decode`, the output file's buffer

Machine and inputs as above. The command line wrote the output file
through `BufWriter::new` (8 KB), and a block of decoded Opus is 7.5 KB
of WAV, so nearly every block was a `write` call. With 256 KB
(`cli::commands::batch::OUTPUT_BUFFER`), three runs of opus-128k to
WAV, `/usr/bin/time`: kernel time 0.11, 0.12, 0.11 s before and 0.02,
0.02, 0.03 s after; user time unchanged (1.03 to 1.06 s); wall time
1.15 -> 1.02 s. opusdec spends 0.06 to 0.07 s in the kernel on the same
file.

### 2026-12-19, `perf/audio-decode`, the Opus decoder

Machine as above, shared with other builds (load average 5 to 40 over
the session, 7 for the timed rounds below). Since wall time moved by a
third from run to run, each command was also counted: user-space
instructions and cycles of the whole process (threads included) from
the processor's counters (`perf_event_open`, a script in the worktree's
`temp/`), which do not move with the load; the cycles still do, by a
few percent. Timed rows: seven rounds, the commands in turn within a
round, each pinned to core 2, the median.

| opus-128k (CELT) -> wav | Instructions | Cycles | Wall | CPU (user + system) |
|---|---|---|---|---|
| ours, 1.5.0 | 26.22 G | 7.42 G | 1.70 s | 1.69 s |
| ours, this branch | 13.99 G | 4.74 to 4.86 G | 1.03 s | 0.98 s |
| opusdec (libopus) | 11.61 G | 4.93 to 4.97 G | 1.07 s | 1.06 s |
| ffmpeg (own decoder) | 9.26 G | 4.36 G | | |

| opus-24k-speech (SILK, hybrid) -> wav | Instructions | Cycles | Wall | CPU |
|---|---|---|---|---|
| ours, 1.5.0 | 25.68 G | 5.76 G | 1.41 s | 1.39 s |
| ours, this branch | 15.34 G | 3.72 G | 0.77 s | 0.76 s |
| opusdec (libopus) | 14.69 G | 4.70 G | 0.98 s | 0.98 s |
| ffmpeg (own decoder) | 9.47 G | 4.02 G | | |

| Target | Ours | Pass line | Result |
|---|---|---|---|
| opus (128 kbit/s, CELT) -> wav: time | 1.03 s | 1.07 s (opusdec) | PASS (1.04x; cycles 1.02 to 1.05x) |
| opus (24 kbit/s, SILK and hybrid) -> wav: time | 0.77 s | 0.98 s (opusdec) | PASS (1.27x; cycles 1.26x) |
| any -> wav: peak memory | 6.5 to 6.7 MB | 3.0 to 4.7 MB (oggdec, opusdec) | the process and its tables |

On opus-128k the table of pulse vectors, the radix-3 and radix-5
butterflies and the stereo de-emphasis took 26.2 G instructions to
17.7; the rest (the table's layout, each pass's turns in order, the
window's loops, the planes) to 14.0. The WAV writer's change moved no
instruction of user space (its cost was in the kernel's page faults).
What changed:

- **Pulse vectors** (`celt::bands::decode_pulses`): the row of the
  pyramid's sizes was built for every band, a pass over its pulses for
  every sample, and updated after every sample. It is now read from a
  table of U(n, k) (built once, a row a pulse count, so a vector with
  few pulses reads along a row), a dimension at a time as libopus's
  `cwrsi`. Still the largest part of CELT (about 18% of its cycles):
  each dimension is a data-dependent branch. A table kept as libopus
  keeps it (the smaller argument's row, as far as a count fits in 32
  bits: 10 KB against 126) was tried and was slower here: the
  lookup's extra arithmetic cost more than the cache it saved.
- **The transform** (`celt::mdct`): the radix-3 and radix-5 passes were
  a generic DFT (every output a sum over the column, its turn found by
  a remainder); they are butterflies of their own. Each pass's turns
  are a table in the order the pass reads them, the first column takes
  no multiplication, and the last radix-4 pass is done in its parent
  without a call per four points. The window's three branches a sample
  are five loops of no branch.
- **De-emphasis** of a stereo pair runs both channels' filters in one
  loop (each is a chain of a multiplication and an addition a sample).
- **SILK**: the short-term synthesis filter is unrolled for its two
  orders (10 and 16), and the resampler's interpolation reads each of
  its twelve phases as one row of eight taps.
- **The planes**: a coupled stream's pair is split in one pass, a gain of
  one is not multiplied, and the converter interleaves a stereo pair in
  one pass where it pushed a sample at a time.

Every change but the butterflies is exact: SILK frames are the same to
the bit, and so is Vorbis. The radix-3 and radix-5 butterflies round
otherwise than the generic sums, so CELT frames are within 3.6e-7 of
1.5.0's (and within 4.2e-7 of opusdec's, where 1.5.0 was within 4.8e-7);
RFC 8251's twelve vectors still pass (every final range, every sample
within one 16-bit step, 99.5 to 109.2 dB).

Left: `rotate_once` (the spreading rotation, about 10% of CELT) is a
chain of a multiplication and an addition a sample, as in libopus; the
transform is plain scalar code (no `simd128` kernel was written: the
native build has none to use without a newer target).

### 2026-12-19, `perf/audio-decode`, the branch whole

The branch's last build against 1.5.0 (04a241a) and the references, on
a quieter machine (load average 6.6 to 8.2): seven rounds (five for
Vorbis), every command in turn within a round, pinned to core 2, the
median of the whole process's wall and CPU (user plus system) time, the
peak resident size of the last round.

| Decoder (9 min 38 s of music) | Wall time | CPU | Speed (x real time) | Peak memory |
|---|---|---|---|---|
| **Vorbis q5** (11 MB) | | | | |
| ours, 1.5.0 | 0.55 s | 0.53 s | 1051x | 200.8 MB |
| ours, this branch | 0.44 s | 0.43 s | 1314x | 6.7 MB |
| oggdec (libvorbis, 16-bit) | 0.70 s | 0.68 s | 826x | 3.6 MB |
| ffmpeg (own decoder) | 0.77 s | 0.72 s | 751x | 69.5 MB |
| **opus-128k** (10 MB) | | | | |
| ours, 1.5.0 | 1.54 s | 1.52 s | 375x | 217.7 MB |
| ours, this branch | 0.96 s | 0.95 s | 602x | 6.4 MB |
| opusdec (libopus) | 1.04 s | 1.02 s | 556x | 4.6 MB |
| ffmpeg -c:a libopus | 1.52 s | 1.50 s | 380x | 69.8 MB |
| ffmpeg (own decoder) | 1.14 s | 1.12 s | 507x | 69.2 MB |
| **opus-24k-speech** (2 MB) | | | | |
| ours, 1.5.0 | 1.25 s | 1.22 s | 462x | 217.5 MB |
| ours, this branch | 0.83 s | 0.81 s | 696x | 6.7 MB |
| opusdec (libopus) | 1.02 s | 1.01 s | 567x | 4.7 MB |
| ffmpeg -c:a libopus | 1.47 s | 1.45 s | 393x | 70.4 MB |
| ffmpeg (own decoder) | 1.06 s | 1.05 s | 545x | 70.2 MB |

| Target | Ours | Pass line | Result |
|---|---|---|---|
| ogg (Vorbis q5) -> wav: time | 0.44 s | 0.70 s (oggdec) | PASS (1.59x) |
| opus (128 kbit/s, CELT) -> wav: time | 0.96 s | 1.04 s (opusdec) | PASS (1.08x) |
| opus (24 kbit/s, SILK and hybrid) -> wav: time | 0.83 s | 1.02 s (opusdec) | PASS (1.23x) |
| any -> wav: peak memory | 6.4 to 6.7 MB | 3.6 to 4.7 MB (oggdec, opusdec) | the process and its tables |

Vorbis was not worked on: its 20% is the WAV no longer held and the
output's buffer.

## What the numbers show

- **Vorbis is fast.** Ahead of every other decoder, libvorbis included
  (which writes half the bytes).
- **Opus is within reach.** Three quarters of libopus's speed on CELT,
  slightly behind ffmpeg's own decoder and ahead of ffmpeg through
  libopus; on SILK and hybrid frames 0.83 of libopus's. The CELT path
  spends its time in the band shapes and the inverse transform, the
  SILK path in its fixed-point synthesis filter and resampler; none is
  vectorised.
- **Memory.** In the first run the decoded length was not known ahead,
  so the WAV writer held every sample until the end; since
  `perf/audio-decode` it writes them as they come and amends the sizes
  (6.5 to 6.7 MB). Into FLAC or MP3 the output was never held.
