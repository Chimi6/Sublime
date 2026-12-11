# WAV <-> AIFF

**Latest** (2026-12-10, `feat/audio-core`): wav to aiff 2123.0 MB/s against sox's 961.9 on the 16-bit input and 1744.7 against 1049.7 on the 24-bit one, aiff to wav 1629.3 against 975.2 and 1375.3 against 927.6, peak memory 4.6 to 4.8 MB against 5.1 to 5.4; every line passes (five alternated rounds on a machine with other work running).

## Purpose

The two uncompressed formats of the audio hub, each read into blocks
of samples and written from them. The conversion is a byte swap
between two headers, so this pair measures the hub itself: the reader's
unpacking, the guard between reader and writer, the writer's packing,
and how the file is read and written.

## Reference

`sox`, the conventional tool for exactly this, run as a process and
timed the same way: the pass line. `ffmpeg` (`-c:a pcm_s16be`,
`pcm_s24be` and their little-endian twins) is a second tool, for
context. The Rust crates are looser peers, implemented in
`bench/src/pairs/wav_aiff.rs`: `hound` reads and writes WAV only and
no crate at hand writes AIFF, so for WAV to AIFF it copies the WAV
through its sample iterator (the same samples, without the swap);
AIFF to WAV is `symphonia` decoding into `hound`.

## Pass lines

Not slower, and no more memory, than sox, in each direction and shape.

## Method

**Machine.** Recorded with each results block from the harness's
machine line.

**Inputs.** Real recordings, the audio corpus of
`bench/pairs/audio-corpus.bash` (listed with their licences in
`wav-flac.md`): `cd`, five 16-bit 44.1 kHz stereo recordings end to
end (211 MB), and `hires`, two 24-bit 96 kHz ones (278 MB). The AIFF
inputs are sox's conversions of them.

**Statistics.** `bench/run.sh wav-aiff`: the four commands of a row are
run in turn, five rounds, and each one's median wall clock of the
whole process is reported (`alternated` in the corpus script), pinned
to the fastest core; peak resident memory from GNU `time`.

## Threats to validity

- The files are read from and written to the page cache: at these
  rates the numbers are memory copies and system calls as much as
  conversion, and a cold disk would level them.
- One machine, with other work running on it at the time (the load is
  noted with the block); alternating the commands spreads a
  disturbance over all of them but does not remove it.
- The hound line is not the same job (no byte swap, WAV out).

## Results

### 2026-12-10, `feat/audio-core`

| Target | Ours | sox | ffmpeg | Rust crates | Result |
|---|---|---|---|---|---|
| wav -> aiff, cd (211.3 MB): throughput (MB/s of input) [cpu 8] | 2123.0 | 961.9 | 759.9 | 243.1 (hound, wav to wav) | PASS |
| wav -> aiff, cd: peak memory (MB) | 4.6 | 5.2 | 68.8 | 5.1 (hound, wav to wav) | PASS |
| aiff -> wav, cd (211.3 MB): throughput (MB/s of input) [cpu 8] | 1629.3 | 975.2 | 431.6 | 460.6 (symphonia + hound) | PASS |
| aiff -> wav, cd: peak memory (MB) | 4.8 | 5.4 | 68.5 | 5.5 (symphonia + hound) | PASS |
| wav -> aiff, hires (277.9 MB): throughput (MB/s of input) [cpu 8] | 1744.7 | 1049.7 | 1105.4 | 229.0 (hound, wav to wav) | PASS |
| wav -> aiff, hires: peak memory (MB) | 4.8 | 5.3 | 71.0 | 5.0 (hound, wav to wav) | PASS |
| aiff -> wav, hires (277.9 MB): throughput (MB/s of input) [cpu 8] | 1375.3 | 927.6 | 420.2 | 373.8 (symphonia + hound) | PASS |
| aiff -> wav, hires: peak memory (MB) | 4.8 | 5.1 | 68.2 | 5.4 (symphonia + hound) | PASS |

pinning: cpu 8 (bench_pin=core); five alternated rounds a command
commit: 83b42b3 (with the pair's scripts and the signature thread, committed after as c73473e; neither touches this path)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

Load average 6.8 before the run and 5.9 after: other builds were
running on the machine. Every margin here is 1.5 times or more, far
past what that moves; no line needs a quiet rerun to be believed, but
the absolute rates would read higher on a quiet machine.

## Conclusions

- The hub costs little: a block is unpacked to 32-bit samples, checked
  (whole frames, samples within their depth), and packed again, at 1.4
  to 2.1 GB/s through the whole process, 1.5 to 2.2 times sox.
- AIFF to WAV is slower than WAV to AIFF (1.4 to 1.6 GB/s against 1.7
  to 2.1): the AIFF reader walks the file for trailing chunks before it
  reads the samples, and the two packers differ. Not looked into.
- Memory is one block: under 5 MB whatever the file's length.
