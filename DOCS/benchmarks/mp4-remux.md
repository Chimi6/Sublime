# MP4 <-> MOV <-> M4A (stream copies)

**Latest** (2026-12-10, `feat/isobmff`): MOV to MP4 with the index first 3686.5 MB/s against `ffmpeg -c copy -movflags +faststart` at 1556.5 (2096.6 with its index last, against ours at 4597.8) and MP4Box at 1119.0, in 7.5 MB of memory against 77.3 and 19.0; fragmented 2991.2 against 1850.2; the audio alone out of 946 MB in 16 ms (ffmpeg 186 ms, MP4Box 36 ms); MP4 with its index moved to the front 4008.7 against 1372.5, MP4Box 3026.0 and the `mp4` crate 2651.7; the index read in 3.1 ms against `mp4parse`'s 138.4 and ffprobe's 81.9. Every line passes but one: reading the index takes 6.8 MB against `mp4parse`'s 5.9. In the module, a copy of the 946 MB file is planned in 9 to 15 ms from 428 KB read in 3 reads, and the muxer takes two hours of chunks at 1.4 microseconds each (five alternated rounds, the input in the page cache, a sync before each run; load 11.5 to 15.5).

## Purpose

The container conversions decode nothing: they read a file's index,
write a new one, and copy the samples between. So this pair measures
what is left: how the index is read (from which end of the file, and
how much of the file is touched to find it), how the copy is laid out
(one pass or two), and what is held in memory meanwhile. It is the work
a browser page runs FFmpeg for when it changes a container, takes the
audio out of a video, or moves the index to the front.

## Reference

`ffmpeg -c copy` (8.1), run as a process and timed the same way: the
pass line, since it is what the conversions replace. Where ours puts the
index first, ffmpeg is given `-movflags +faststart` (its second pass
over the output is then part of the job); a column note gives it
without, for the one-pass job.

Context, not pass lines:

- **MP4Box** (GPAC 26.07, from Homebrew), the reference packager for
  the format: `-add in -new out` (import and rewrite, interleaved, index
  first), `-add in#audio -new out` for the audio alone, and
  `-inter 500 in -out out` for the rewrite of an MP4. It is given
  `-tmp` on the data disk; its default temporary directory is `/tmp`.
- **The `mp4` crate** (0.14), its reader into its writer a sample at a
  time, which is the crate's own copy example
  (`bench/src/pairs/mp4_remux.rs`). It writes the tracks one after
  another with the index last, and takes H.264 and AAC, so it stands in
  the MP4 to MP4 row only.
- **The `mp4parse` crate** (0.17, Firefox's parser) and the `mp4`
  crate's header read, for reading the index alone; `ffprobe` beside
  them.

mp4v2 and AtomicParsley are not installed and were not measured:
neither changes a container (they edit tags in place).

## Pass lines

Not slower, and no more memory, than `ffmpeg -c copy` doing the same
job, in each row. For reading the index: not slower and no more memory
than `mp4parse`.

## Method

**Machine.** Recorded with each results block from the harness's
machine line, with the load average at the end of the run.

**Input.** Made by the pair's script with ffmpeg: its `testsrc2`
picture with noise over it (so the encoder cannot make it small) and a
sine tone, 1920 by 1080 at 30 frames a second, H.264 (ultrafast, 20
Mbit/s, a key frame every 60 frames, two B-frames) and AAC (160 kbit/s
stereo), 407 seconds: 946 MB, 12,210 video and 19,080 audio samples,
with the index after the media as ffmpeg leaves it. The MOV is ffmpeg's
copy of it. `bench/run.sh mp4-remux 1024`.

**Correctness first.** Before anything is timed, each tool's output is
decoded by ffmpeg without an error and its packets compared with the
input's, stream for stream (`ffmpeg -i X -map 0:v -map 0:a -c copy -f
streamhash`): ours in each layout, the `mp4` crate's and MP4Box's. A
tool whose output fails is said on standard error and its row is not a
measurement.

**Statistics.** The commands of a row are run in turn, five rounds
(`alternated`), each pinned to the fastest core, and the median wall
clock of the whole process is reported; peak resident memory from GNU
`time`. The input is read once beforehand, so every tool reads it from
the page cache. Each run writes up to a gigabyte, so `sync` is run
before each (outside its time: `bench_before_run`): without it the
kernel's write throttling, not the tool, decided the row (a first run
of this pair had our own copy at 850 and 2,900 MB/s for the same work
in two rows). Reading the index is nine rounds and no sync.

## Threats to validity

- Page cache to page cache: these are memory copies and system calls. A
  cold disk would bring every tool to the disk's speed, and the order
  would follow how many times each reads and writes the file (ours and
  ffmpeg without fast start once; ffmpeg with fast start and MP4Box
  twice).
- The audio-alone row is all index: ours takes a few hundredths of a
  second, most of it the process, so its MB/s says only that the video
  is not read.
- One machine, in use at the time (the load is noted); alternating
  spreads a disturbance over the commands of a row but does not remove
  it.
- One input shape: 31,000 samples. A file of many more samples (hours
  of low bit rate video) weighs the index work more; uncompressed audio
  and fragmented inputs were not timed.
- MP4Box interleaves and the `mp4` crate does not interleave at all:
  neither writes the file ours does.
- Memory: ours holds the index as 24 bytes a sample; the binary's own
  5 MB is most of the 7.

## The module

`bench/pairs/mp4-remux-wasm.mjs` runs the WebAssembly module under node
on the same MOV, the file staying on disk: `remux` plans the copy from
ranges read through a callback, and `createMuxer` is fed two hours of
chunks (216,000 of video, 337,500 of audio) of real sizes. Its lines
are recorded with each results block. There is no reference: the tools
above do not run in a page, and FFmpeg built for WebAssembly was not
measured.

## Results

### 2026-12-10, `feat/isobmff`

| Target | Ours | ffmpeg -c copy | MP4Box | Rust crates | Result |
|---|---|---|---|---|---|
| mov -> mp4, index first (946.2 MB): throughput (MB/s of input) [cpu 8] | 3686.5 | 1556.5 (+faststart); 2096.6 (index last) | 1119.0 | n/a (the mp4 crate does not read this MOV) | PASS |
| mov -> mp4: peak memory (MB) | 7.5 | 77.3 (+faststart); 75.9 (index last) | 19.0 | n/a | PASS |
| mov -> mp4, index last: throughput (MB/s of input) [cpu 8] | 4597.8 | 2219.4 | n/a | n/a | PASS |
| mov -> mp4, fragmented: throughput (MB/s of input) [cpu 8] | 2991.2 | 1850.2 | n/a | n/a | PASS |
| mov -> mp4, fragmented: peak memory (MB) | 11.7 | 75.2 | n/a | n/a | PASS |
| mp4 -> m4a, the audio alone: throughput (MB/s of input) [cpu 8] | 60479.6 | 5084.3 | 26436.1 | n/a | PASS |
| mp4 -> m4a: peak memory (MB) | 6.1 | 72.6 | 18.9 | n/a | PASS |
| mp4 -> mp4, index moved first: throughput (MB/s of input) [cpu 8] | 4008.7 | 1372.5 | 3026.0 | 2651.7 (mp4: reader into writer, index last) | PASS |
| mp4 -> mp4: peak memory (MB) | 7.2 | 75.7 | 18.4 | 11.6 (mp4) | PASS |
| reading the index, index at the end (ms) [cpu 8] | 3.1 | 81.9 (ffprobe) | n/a | 138.4 (mp4parse); 3.3 (mp4) | PASS |
| reading the index: peak memory (MB) | 6.8 | 71.1 (ffprobe) | n/a | 5.9 (mp4parse); 6.8 (mp4) | FAIL |

pinning: cpu 8 (bench_pin=core); runs a command: five alternated rounds, the input in the page cache, a sync before each run
commit: 86e5d8c
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K
load average at the end of the run: 11.52 15.51 17.56 (the machine was in use: 14 to 16 through the run)

Every output was checked first, as the method says, and none failed:
ours with the index first, the audio alone and fragmented, the `mp4`
crate's copy and MP4Box's each decode cleanly and hold the input's
packets.

Reading the rows:

- **MOV to MP4.** Ours with the index first is one pass: the index is
  built from the source's before anything is written. ffmpeg with
  `+faststart` writes the file and then moves it; MP4Box imports into a
  temporary file and then interleaves. Ours is 2.4 times ffmpeg's rate
  for the same result and 3.3 times MP4Box's, and still 1.8 times
  ffmpeg writing the index last, which is the one-pass job for both
  (4597.8 against 2219.4 when ours writes it last too).
- **Memory.** Ours is the binary and the index (24 bytes a sample;
  31,290 samples here), 6 to 7.5 MB, and 11.7 MB fragmented, which holds
  two seconds of media at a time. ffmpeg's 73 to 77 MB is mostly the
  program.
- **The audio alone** reads the index and copies 7.8 MB: 16 ms for ours,
  186 for ffmpeg, 36 for MP4Box.
- **Reading the index** from the end of the file: ours and the `mp4`
  crate seek to it (3 ms); `mp4parse` takes a reader with no seek and
  reads through the media to reach it (138 ms from the page cache; from
  a disk or a network, the whole file). Our peak is 0.9 MB over
  `mp4parse`'s: the one failing line. Each sample is 24 bytes in our
  index and the `moov` box is held beside it while it is parsed.

The module, under node 26 (`bench/pairs/mp4-remux-wasm.mjs`,
`sublime-fast.wasm` at commit d4a026c, the same MOV on disk):

| | |
|---|---|
| `remux` mov -> mp4: planning | 9.3 ms (14.8 on another run); 428,220 bytes read of 946.2 MB, in 3 reads; the plan is 419,997 bytes made by the module and 1 range of the source |
| the same, written by `writeTo` through node's file calls | 946.2 MB in 0.36 to 0.51 s (1859 to 2636 MB/s); ffmpeg reads from the result the packets of the source |
| `remux` mov -> m4a: planning | 10.9 ms; the same 3 reads; 7.8 MB out: 77,181 bytes made and 12,209 ranges |
| `remux` mov -> mp4, `start: 60, end: 120, strip-metadata` | 2.9 ms; the same 3 reads; 141.2 MB out: 62,903 bytes made and 4 ranges |
| muxer, `end`: two hours, 553,504 chunks, 5.4 GB through `onData` | 0.79 s: 1.43 microseconds a chunk |
| muxer, `faststart` (`expectedDuration: 7200`) | 0.81 s: 1.47 microseconds a chunk; the index fitted its room |
| muxer, `fragmented` (the chunks' bytes go through the module) | 1.64 s: 2.97 microseconds a chunk, 3280 MB/s; 3,601 writes |
| the module's memory, two hours through the muxer | 14 MB held while muxing; 34 MB at `finish` (the index, about 10 MB, is built and handed over); nothing more for a second muxer; none held by `fragmented` |

A browser does the copy itself (a `Blob` of slices), so the page's cost
of a container change, a mute, a strip or a cut of a 946 MB file is the
planning line: about a hundredth of a second and 428 KB read. Not
measured: a browser (node's file calls stand in for it), a real
encoder's chunks, and FFmpeg built for WebAssembly doing the same.

