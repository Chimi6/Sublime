# Ogg Vorbis and Opus -> WAV

**Latest** (2026-12-19, `feat/vorbis-opus-decode` at e29bb1b, first run: on 9 min 38 s of music, on one core, our Vorbis decoder is the fastest of the four, 1.3 times oggdec and 1.4 times ffmpeg's own; our Opus decoder is 0.73 times opusdec on CELT at 128 kbit/s and 0.83 times on SILK and hybrid at 24 kbit/s, between ffmpeg's own decoder and ffmpeg through libopus. Peak memory is 200 to 218 MB against 3 to 70: the WAV is held whole, its length unknown until the end.)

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
