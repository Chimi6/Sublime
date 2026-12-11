# Matroska and WebM remux

**Latest** (2026-12-10, `feat/ebml-ogg-ts`, second run, on a shared machine: mkv to mkv 2027.2 MB/s against ffmpeg's 895.8 and mkvmerge's 1244.2 on a 959 MB H.264 film (PASS), webm to mkv 814.4 against 702.8 and 870.4 (FAIL against mkvmerge; 3049.5 against 177.5 and 503.1 in the first run), mkv to webm 987.9 against 413.6 and 687.6 (PASS), webm to opus 7354.1 against 2816.0 and mkvextract's 5492.7 (PASS), ts to mkv 2178.4 against 844.3 and 440.0 (PASS); peak memory 5.1 to 11.2 MB against ffmpeg's 70 to 81 and MKVToolNix's 27 to 58 (PASS throughout). The rates of the two runs differ by up to four times on the same file: these are copies through the page cache on a machine short of memory, and no margin under two times is settled.)

## Purpose

Moving the streams of a film from one container to another without
decoding them: a Matroska file written again with a fresh index, WebM
to Matroska and back, the sound of a WebM file alone as Ogg Opus, a
transport stream into Matroska. Nothing is computed on the pictures or
the sound, so what is measured is the reader finding the packets, the
writer wrapping them, and how the two read and write a gigabyte.

## Reference

`ffmpeg` 8.1.3 (`-map 0 -c copy`) and MKVToolNix v104.0 (`mkvmerge`,
and `mkvextract` for the sound alone), each run as a process and timed
as ours is. They are the two tools people remux with; both do more
than we do (ffmpeg probes and holds a general packet queue, mkvmerge
parses the video stream to check it), so they are loose references of
the kind the README describes. The gate of a row is the faster of the
two in that row.

No Rust crate remuxes Matroska. Three that read it or a transport
stream are compiled into the bench binary
(`bench/src/pairs/media.rs`) and shown in extra rows beside our remux,
each for what it does:

- `matroska-demuxer` 0.8.1: reads every frame and adds up the bytes.
  Demux only, nothing written.
- `webm-iterable` 0.7.1 (on `ebml-iterable` 0.7.1): iterates every EBML
  element (read only), and in a second mode writes each back with its
  `WebmWriter`, Segment and Clusters with size "not known". That copy
  is not a remux: the SeekHead and Cues go out as read, with the
  input's positions.
- `mpeg2ts` 0.6.1: reads every transport packet and assembles the PES
  packets. Demux only.

They are floors for reading, not lines: ours is not judged against
them.

## Pass lines

- Each direction: not slower than the faster of ffmpeg and mkvmerge
  (mkvextract for webm to opus).
- Peak memory: no more than the leaner of the two.

## Method

**Machine.** Recorded with each results block from the harness's
machine line: an i7-13700K (8 performance and 8 efficiency cores, 24
logical processors), 31 GB of memory, Linux 7.2.7, files on btrfs on
an NVMe drive. The machine was shared with other builds throughout;
the load averages are with each block.

**Inputs** (`bench/pairs/media-inputs.bash`, made once under
`$SUBLIME_BENCH_DATA/media`, never committed). Synthetic pictures
(`testsrc2` at 1280x720 and 30 frames a second, with noise added so
the encoder spends its bit rate) and sound (pink noise under a tone
switched on and off), encoded whole by ffmpeg:

| File | What | Size | Length |
|---|---|---|---|
| `film-h264.mkv` | H.264 (x264 ultrafast, key frame every 60, two B-frames, asked for 6.5 Mb/s) and AAC at 128 kb/s, in Matroska | 1,005,651,840 bytes (959.1 MB) | 20 min 10 s |
| `film-vp9.webm` | VP9 (libvpx, realtime deadline, asked for 6.5 Mb/s) and Opus, in WebM | 1,013,345,422 bytes (966.4 MB) | 15 min |
| `film-vp9.mkv` | `film-vp9.webm` copied into Matroska by ffmpeg | 1,013,348,188 bytes (966.4 MB) | 15 min |
| `film-h264.ts` | the first 570 s of `film-h264.mkv` copied into a transport stream by ffmpeg | 489,755,792 bytes (467.1 MB) | 9 min 30 s |

A short clip repeated by stream copy (`ffmpeg -stream_loop`) was tried
first and dropped: the Opus stream it writes has page positions that
fall behind its packets at every repeat, and a damaged input says
little about a remuxer.

**Commands.**

    sublime convert -q IN OUT                       (and --no-video for webm to opus; the flag was --track audio when these runs were made)
    ffmpeg -hide_banner -loglevel error -y -i IN -map 0 -c copy OUT     (-vn -c copy for webm to opus)
    mkvmerge -q -o OUT IN                           (--webm for mkv to webm)
    mkvextract -q IN tracks 1:OUT.opus
    sublime convert -q IN - --to mkv | cat > OUT    (the pipe row)
    sublime convert -q --start 600 --end 1200 IN OUT
    ffmpeg ... -ss 600 -to 1200 -i IN -map 0 -c copy OUT
    mkvmerge -q -o OUT --split parts:600s-1200s IN

**Statistics.** `bench/run.sh mkv-remux`: the commands of a row are run
in turn and each one's median wall clock of the whole process is
reported (`alternated`, from the audio pairs): five rounds from the
second run, three in the first. Peak resident memory is GNU `time`'s,
of the last round. Every command is pinned to the fastest core
(`bench_pin=core`): each is a copy on one thread. ffmpeg has threads
of its own for reading and writing, which one core makes take turns,
so from the second run one extra row gives all three commands the
performance cores.

**Page cache.** Each input is read through once (`cat > /dev/null`)
before its rows, so no command pays for bringing it in. Outputs are
written into the page cache and removed before each command runs;
nothing waits for the disk.

**Throughput** is the input file's bytes over the wall clock, for the
cut rows too: the whole 959 MB, though a cut reads 20 of the film's
20 minutes 10 seconds and writes half.

**Checks** (`SUBLIME_BENCH_CHECK=1 bench/run.sh mkv-remux`, nothing
timed): each direction's output is put to the tools that read it; the
table is under Correctness.

## Threats to validity

- **The numbers are the page cache's as much as the converters'.** A
  gigabyte is read from memory and a gigabyte written to memory, on a
  machine with 7 to 13 GB free of 31 while other builds ran. Our
  webm to mkv read 3049.5 MB/s in one run and 814.4 in the next; ffmpeg
  on the same row read 177.5 and 702.8. Each tool allocates, dirties
  and frees a gigabyte of cache per command, and the kernel's writeback
  falls on whichever is running. Alternating spreads that; five rounds
  did not remove it.
- One machine, one file system (btrfs), one kernel.
- One core for every command. ffmpeg is the tool this costs: the extra
  row on the performance cores is there to show how much (in the one
  run that has it, ffmpeg read 749.0 there against 895.8 on one core,
  so not at all in that run, and ours fell from 2027.2 to 939.0, which
  is the noise above, not the cores).
- Synthetic films. A remuxer sees packet sizes and counts, which are a
  real encoder's here, but one bit rate (about 6.5 Mb/s), one frame
  size, two tracks, no subtitles, attachments or chapters. A file of
  many small packets (low bit rates, sound only) costs more per byte;
  the Ogg pair has that shape.
- The inputs are ffmpeg's own files, which favours nobody obviously but
  is one muxer's layout (clusters of about a second, SimpleBlocks, Cues
  at the end).
- The crate rows are not the same job and are not lines.
- Memory is the last round's, not a median.

## Correctness

2026-12-10, commit 31db21e, the outputs of the same binary the runs
timed. A whole film is not decoded (six gigabyte files of video):
each direction's first 60 seconds are cut by the same converter
(`--end 60`) and that is decoded; the sound alone is decoded whole.
The stream MD5s
(`ffmpeg -v error -i X -map 0 -c copy -f streamhash -hash md5 -`,
the values sorted) are of the whole files.

| Direction | Check | Result | Seen |
|---|---|---|---|
| mkv -> mkv, h264+aac | stream MD5s equal the input's | PASS | be1b127f7bf322bb9582c463366ed3c9 e550ec978e4bad70d16ec1f72e91871e |
| mkv -> mkv, h264+aac | mkvmerge -J: no errors, no warnings | PASS | 0 errors, 0 warnings, 2 tracks |
| mkv -> mkv, h264+aac | mkvinfo reads it | PASS | 68 lines |
| mkv -> mkv, h264+aac | ffmpeg decodes the first 60 s (`--end 60`) without a message | PASS | nothing printed |
| mkv -> mkv into a pipe, h264+aac | stream MD5s equal the input's | PASS | be1b127f7bf322bb9582c463366ed3c9 e550ec978e4bad70d16ec1f72e91871e |
| mkv -> mkv into a pipe, h264+aac | mkvmerge -J: no errors, no warnings | PASS | 0 errors, 0 warnings, 2 tracks |
| mkv -> mkv into a pipe, h264+aac | mkvinfo reads it | PASS | 69 lines |
| webm -> mkv, vp9+opus | stream MD5s equal the input's | PASS | 037296b09e79c0f82bc244f97625297e 3c62f03a6c34d5c9888e9513f0db2236 |
| webm -> mkv, vp9+opus | mkvmerge -J: no errors, no warnings | PASS | 0 errors, 0 warnings, 2 tracks |
| webm -> mkv, vp9+opus | mkvinfo reads it | PASS | 68 lines |
| webm -> mkv, vp9+opus | ffmpeg decodes the first 60 s (`--end 60`) without a message | PASS | nothing printed |
| mkv -> webm, vp9+opus | stream MD5s equal the input's | PASS | 037296b09e79c0f82bc244f97625297e 3c62f03a6c34d5c9888e9513f0db2236 |
| mkv -> webm, vp9+opus | mkvmerge -J: no errors, no warnings | PASS | 0 errors, 0 warnings, 2 tracks |
| mkv -> webm, vp9+opus | mkvinfo reads it | PASS | 68 lines |
| mkv -> webm, vp9+opus | ffmpeg decodes the first 60 s (`--end 60`) without a message | PASS | nothing printed |
| webm -> opus, vp9+opus | stream MD5s equal the input's sound (`-map 0:a`) | PASS | 3c62f03a6c34d5c9888e9513f0db2236 |
| webm -> opus, vp9+opus | opusinfo: no warnings, no errors | PASS | Playback length: 15m:00.000s |
| webm -> opus, vp9+opus | ffmpeg decodes the whole output without a message | PASS | nothing printed |
| ts -> mkv, h264+aac | stream MD5s equal those of ffmpeg's ts -> mkv | FAIL | wanted 33688be7a4c3bee793e96b94131ab6cd 5c85ecc795d7ab102186a0799e907145, got 147d41a143d332541f7109b59965aec4 33688be7a4c3bee793e96b94131ab6cd |
| ts -> mkv, h264+aac | stream MD5s equal those of ffmpeg's ts -> mkv, sound only (`-map 0:a`) | PASS | 33688be7a4c3bee793e96b94131ab6cd |
| ts -> mkv, h264+aac | stream MD5s equal those of mkvmerge's ts -> mkv | PASS | 147d41a143d332541f7109b59965aec4 33688be7a4c3bee793e96b94131ab6cd |
| ts -> mkv, h264+aac | mkvmerge -J: no errors, no warnings | PASS | 0 errors, 0 warnings, 2 tracks |
| ts -> mkv, h264+aac | mkvinfo reads it | PASS | 39 lines |
| ts -> mkv, h264+aac | ffmpeg decodes the first 60 s (`--end 60`) without a message | PASS | nothing printed |
| mkv -> mkv, 600 s to 1200 s | mkvmerge -J: no errors, no warnings | PASS | 0 errors, 0 warnings, 2 tracks |
| mkv -> mkv, 600 s to 1200 s | mkvinfo reads it | PASS | 68 lines |
| mkv -> mkv, 600 s to 1200 s | ffmpeg decodes the whole cut without a message | PASS | nothing printed |
| mkv -> mkv, 600 s to 1200 s | length and packets, beside ffmpeg's cut (recorded, not a line) | PASS | ours h264,18000 aac,28127 600.000000; ffmpeg h264,18062 aac,28221 602.160000 |

Load average 8.5 before the checks and 10.9 after.

- **The one FAIL is expected and is not a fault.** From a transport
  stream our video packets are not ffmpeg's: ours are mkvmerge's, byte
  for byte (the third ts row), and the sound is the same in all three.
  On the first 4 MB of the stream every video packet of ffmpeg's is
  6 bytes longer than ours (463,795 against 463,789, and so on), the
  size of an access unit delimiter with its length: ffmpeg keeps the
  delimiters a transport stream carries, mkvmerge and ours drop them.
  The NAL units were not listed to confirm it is the delimiter and
  nothing else; the decoder's silence and the match with mkvmerge are
  the evidence.
- A transport stream cannot be compared with its Matroska output
  directly (start codes against lengths, ADTS headers against none),
  so there is no "equals the input" row for it.
- `mkvinfo` on the ts output is 39 lines against 68: the file has no
  tags and no title to list.
- The cut is 600.000 s and 18,000 pictures because a key frame falls
  on 600 s in this film (one every 2 s); ffmpeg's begins at the same
  key frame and runs 2.16 s longer at the end. On a film whose key
  frames do not fall on the cut, ours begins up to one group of
  pictures early (`DOCS/formats/streaming.md`).
- A file written into a pipe passes the same checks. What it lacks is
  what cannot be written afterwards: the Segment's size, the SeekHead's
  entry for the Cues, and the Duration where the source states none
  (`DOCS/formats/matroska.md`); mkvmerge does not warn about any of
  the three and `mkvinfo` lists one line more for it.
- Not checked: `oggz-validate` (the `oggz` tools are not installed on
  this machine); a full decode of each gigabyte output; playback in a
  player.

## Results

### 2026-12-10, `feat/ebml-ogg-ts`, second run (five rounds)

| Target | Ours | Reference 1 | Reference 2 | Result |
|---|---|---|---|---|
| mkv -> mkv, h264+aac (959.1 MB): throughput (MB/s of input) [cpu 8] | 2027.2 | 895.8 (ffmpeg) | 1244.2 (mkvmerge) | PASS |
| mkv -> mkv, h264+aac: peak memory (MB) | 10.3 | 75.6 (ffmpeg) | 57.5 (mkvmerge) | PASS |
| [extra] mkv -> mkv, h264+aac (959.1 MB), ours into a pipe (`- --to mkv | cat > file`): throughput (MB/s of input) [cpu 8] | 2057.6 | 895.8 (ffmpeg, to a file) | 1244.2 (mkvmerge, to a file) | n/a |
| [extra] mkv -> mkv, h264+aac, ours into a pipe: peak memory (MB) | 10.4 | 75.6 (ffmpeg, to a file) | 57.5 (mkvmerge, to a file) | n/a |
| [extra] mkv, h264+aac (959.1 MB), the Rust crates beside our remux: throughput (MB/s of input) [cpu 8] | 2027.2 (remux) | 2212.7 (matroska-demuxer, demux only) | 8587.5 (webm-iterable, elements read only), 2140.9 (webm-iterable, elements written back: not a remux) | n/a |
| [extra] mkv, h264+aac, the Rust crates beside our remux: peak memory (MB) | 10.3 (remux) | 6.1 (matroska-demuxer, demux only) | 6.4 (webm-iterable, elements read only), 6.9 (webm-iterable, elements written back: not a remux) | n/a |
| [extra] mkv -> mkv, h264+aac: output size (% of the input) | 99.999 | 100.000 (ffmpeg) | 99.973 (mkvmerge) | n/a |
| [extra] mkv -> mkv, h264+aac (959.1 MB), the performance cores: throughput (MB/s of input) [cpus 0-15] | 939.0 | 749.0 (ffmpeg) | 1145.6 (mkvmerge) | n/a |
| webm -> mkv, vp9+opus (966.4 MB): throughput (MB/s of input) [cpu 8] | 814.4 | 702.8 (ffmpeg) | 870.4 (mkvmerge) | FAIL |
| webm -> mkv, vp9+opus: peak memory (MB) | 7.8 | 71.2 (ffmpeg) | 48.0 (mkvmerge) | PASS |
| [extra] webm, vp9+opus (966.4 MB), the Rust crates beside our remux: throughput (MB/s of input) [cpu 8] | 814.4 (remux) | 2713.6 (matroska-demuxer, demux only) | 8646.0 (webm-iterable, elements read only), 1712.5 (webm-iterable, elements written back: not a remux) | n/a |
| [extra] webm, vp9+opus, the Rust crates beside our remux: peak memory (MB) | 7.8 (remux) | 6.1 (matroska-demuxer, demux only) | 6.3 (webm-iterable, elements read only), 7.4 (webm-iterable, elements written back: not a remux) | n/a |
| [extra] webm -> mkv, vp9+opus: output size (% of the input) | 100.000 | 100.000 (ffmpeg) | 99.978 (mkvmerge) | n/a |
| mkv -> webm, vp9+opus (966.4 MB): throughput (MB/s of input) [cpu 8] | 987.9 | 413.6 (ffmpeg) | 687.6 (mkvmerge) | PASS |
| mkv -> webm, vp9+opus: peak memory (MB) | 8.1 | 71.5 (ffmpeg) | 47.9 (mkvmerge) | PASS |
| [extra] mkv -> webm, vp9+opus: output size (% of the input) | 100.000 | 100.000 (ffmpeg) | 99.978 (mkvmerge) | n/a |
| webm -> opus (`--no-video`), vp9+opus (966.4 MB): throughput (MB/s of input) [cpu 8] | 7354.1 | 2816.0 (ffmpeg) | 5492.7 (mkvextract) | PASS |
| webm -> opus (`--no-video`), vp9+opus: peak memory (MB) | 5.1 | 70.0 (ffmpeg) | 26.8 (mkvextract) | PASS |
| [extra] webm -> opus, vp9+opus: output size (% of the input) | 0.716 | 0.716 (ffmpeg) | 0.718 (mkvextract) | n/a |
| ts -> mkv, h264+aac (467.1 MB): throughput (MB/s of input) [cpu 8] | 2178.4 | 844.3 (ffmpeg) | 440.0 (mkvmerge) | PASS |
| ts -> mkv, h264+aac: peak memory (MB) | 11.2 | 81.0 (ffmpeg) | 56.1 (mkvmerge) | PASS |
| [extra] ts, h264+aac (467.1 MB), the Rust crate beside our remux: throughput (MB/s of input) [cpu 8] | 2178.4 (remux) | 1512.8 (mpeg2ts, PES packets read only) | n/a | n/a |
| [extra] ts, h264+aac, the Rust crate beside our remux: peak memory (MB) | 11.2 (remux) | 6.9 (mpeg2ts, PES packets read only) | n/a | n/a |
| [extra] ts -> mkv, h264+aac: output size (% of the input) | 96.910 | 96.931 (ffmpeg) | 96.899 (mkvmerge) | n/a |
| [extra] mkv -> mkv, 600 s to 1200 s of h264+aac (959.1 MB) (`--start 600 --end 1200`): throughput (MB/s of the whole input) [cpu 8] | 3942.7 | 2628.3 (ffmpeg -ss -to) | 2383.0 (mkvmerge --split parts:) | n/a |
| [extra] mkv -> mkv, 600 s to 1200 s of h264+aac: peak memory (MB) | 14.9 | 74.1 (ffmpeg -ss -to) | 57.2 (mkvmerge --split parts:) | n/a |
| [extra] mkv -> mkv, 600 s to 1200 s of h264+aac: output size (% of the input) | 49.518 | 49.709 (ffmpeg) | 49.505 (mkvmerge) | n/a |

pinning: cpu 8 (bench_pin=core); runs a command: five alternated rounds (one extra row on the performance cores, named in it)
commit: 31db21e (plus the uncommitted bench files of this pair, which the binary under test does not include)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

Load average 3.9, 8.4, 12.9 before the run and 7.6, 8.3, 12.3 after;
13 GB of memory available before it.

- **webm to mkv fails against mkvmerge**: 814.4 against 870.4, where
  the first run read 3049.5 against 503.1 on the same file with the
  same binary. mkv to webm fell the same way (987.9 from 2169.2) and
  still passes. Nothing in the converter differs between the runs; the
  likely reason is the page cache (Threats), and the row is recorded
  as it was measured. It is not settled either way.
- Ours on the performance cores read 939.0 against 2027.2 on one core
  a minute earlier, and mkvmerge was ahead of it there (1145.6). The
  same disturbance, by the look of it; the row does not show what it
  was added to show.
- Ours into a pipe was as fast as into a file in this run (2057.6
  against 2027.2) and a fifth slower in the first (1736.0 against
  2189.7).

### 2026-12-10, `feat/ebml-ogg-ts`, first run (three rounds)

| Target | Ours | Reference 1 | Reference 2 | Result |
|---|---|---|---|---|
| mkv -> mkv, h264+aac (959.1 MB): throughput (MB/s of input) [cpu 8] | 2189.7 | 753.3 (ffmpeg) | 1548.8 (mkvmerge) | PASS |
| mkv -> mkv, h264+aac: peak memory (MB) | 10.3 | 75.6 (ffmpeg) | 57.4 (mkvmerge) | PASS |
| [extra] mkv -> mkv, h264+aac (959.1 MB), ours into a pipe (`- --to mkv | cat > file`): throughput (MB/s of input) [cpu 8] | 1736.0 | 753.3 (ffmpeg, to a file) | 1548.8 (mkvmerge, to a file) | n/a |
| [extra] mkv -> mkv, h264+aac, ours into a pipe: peak memory (MB) | 10.4 | 75.6 (ffmpeg, to a file) | 57.4 (mkvmerge, to a file) | n/a |
| [extra] mkv, h264+aac (959.1 MB), the Rust crates beside our remux: throughput (MB/s of input) [cpu 8] | 2189.7 (remux) | 2186.5 (matroska-demuxer, demux only) | 8636.2 (webm-iterable, elements read only), 1954.8 (webm-iterable, elements written back: not a remux) | n/a |
| [extra] mkv, h264+aac, the Rust crates beside our remux: peak memory (MB) | 10.3 (remux) | 6.3 (matroska-demuxer, demux only) | 6.4 (webm-iterable, elements read only), 7.3 (webm-iterable, elements written back: not a remux) | n/a |
| [extra] mkv -> mkv, h264+aac: output size (% of the input) | 99.999 | 100.000 (ffmpeg) | 99.973 (mkvmerge) | n/a |
| webm -> mkv, vp9+opus (966.4 MB): throughput (MB/s of input) [cpu 8] | 3049.5 | 177.5 (ffmpeg) | 503.1 (mkvmerge) | PASS |
| webm -> mkv, vp9+opus: peak memory (MB) | 8.0 | 70.7 (ffmpeg) | 48.1 (mkvmerge) | PASS |
| [extra] webm, vp9+opus (966.4 MB), the Rust crates beside our remux: throughput (MB/s of input) [cpu 8] | 3049.5 (remux) | 2399.9 (matroska-demuxer, demux only) | 9257.6 (webm-iterable, elements read only), 849.3 (webm-iterable, elements written back: not a remux) | n/a |
| [extra] webm, vp9+opus, the Rust crates beside our remux: peak memory (MB) | 8.0 (remux) | 6.1 (matroska-demuxer, demux only) | 6.4 (webm-iterable, elements read only), 7.2 (webm-iterable, elements written back: not a remux) | n/a |
| [extra] webm -> mkv, vp9+opus: output size (% of the input) | 100.000 | 100.000 (ffmpeg) | 99.978 (mkvmerge) | n/a |
| mkv -> webm, vp9+opus (966.4 MB): throughput (MB/s of input) [cpu 8] | 2169.2 | 517.9 (ffmpeg) | 708.0 (mkvmerge) | PASS |
| mkv -> webm, vp9+opus: peak memory (MB) | 7.8 | 71.1 (ffmpeg) | 47.8 (mkvmerge) | PASS |
| [extra] mkv -> webm, vp9+opus: output size (% of the input) | 100.000 | 100.000 (ffmpeg) | 99.978 (mkvmerge) | n/a |
| webm -> opus (`--no-video`), vp9+opus (966.4 MB): throughput (MB/s of input) [cpu 8] | 8142.4 | 3000.3 (ffmpeg) | 6128.9 (mkvextract) | PASS |
| webm -> opus (`--no-video`), vp9+opus: peak memory (MB) | 5.2 | 70.1 (ffmpeg) | 26.9 (mkvextract) | PASS |
| [extra] webm -> opus, vp9+opus: output size (% of the input) | 0.716 | 0.716 (ffmpeg) | 0.718 (mkvextract) | n/a |
| ts -> mkv, h264+aac (467.1 MB): throughput (MB/s of input) [cpu 8] | 2342.4 | 868.5 (ffmpeg) | 448.5 (mkvmerge) | PASS |
| ts -> mkv, h264+aac: peak memory (MB) | 11.1 | 81.6 (ffmpeg) | 56.2 (mkvmerge) | PASS |
| [extra] ts, h264+aac (467.1 MB), the Rust crate beside our remux: throughput (MB/s of input) [cpu 8] | 2342.4 (remux) | 1450.3 (mpeg2ts, PES packets read only) | n/a | n/a |
| [extra] ts, h264+aac, the Rust crate beside our remux: peak memory (MB) | 11.1 (remux) | 7.0 (mpeg2ts, PES packets read only) | n/a | n/a |
| [extra] ts -> mkv, h264+aac: output size (% of the input) | 96.910 | 96.931 (ffmpeg) | 96.899 (mkvmerge) | n/a |
| [extra] mkv -> mkv, 600 s to 1200 s of h264+aac (959.1 MB) (`--start 600 --end 1200`): throughput (MB/s of the whole input) [cpu 8] | 4104.6 | 2699.4 (ffmpeg -ss -to) | 2556.0 (mkvmerge --split parts:) | n/a |
| [extra] mkv -> mkv, 600 s to 1200 s of h264+aac: peak memory (MB) | 15.1 | 74.5 (ffmpeg -ss -to) | 57.2 (mkvmerge --split parts:) | n/a |
| [extra] mkv -> mkv, 600 s to 1200 s of h264+aac: output size (% of the input) | 49.518 | 49.709 (ffmpeg) | 49.505 (mkvmerge) | n/a |

pinning: cpu 8 (bench_pin=core); runs a command: three alternated rounds
commit: 31db21e (plus the uncommitted bench files of this pair, which the binary under test does not include)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

Load average 19.0, 17.1, 16.7 before the run and 19.0, 17.5, 16.9
after: other builds had the machine. The inputs had been written
seconds before (the run made them), so the cache was busiest in this
one. ffmpeg's 177.5 on webm to mkv is a third of what it read on any
other row and is not believed as its rate. The row on the performance
cores did not exist yet.

## Conclusions

- **Where two runs agree, ours is ahead by a margin the noise does
  not reach**: mkv to mkv 2.0 to 2.2 GB/s against mkvmerge's 1.2 to
  1.5 and ffmpeg's 0.75 to 0.9; ts to mkv 2.2 to 2.3 GB/s against
  ffmpeg's 0.85 and mkvmerge's 0.44; webm to opus 1.3 times
  mkvextract and 2.6 times ffmpeg.
- **webm to mkv and mkv to webm are not settled.** One run has ours at
  six and three times mkvmerge, the other at 0.94 and 1.4 times. A
  rerun on a quiet machine, with memory to spare, is owed before
  either number is quoted.
- **Memory is one cluster and a group of pictures**: 5 to 11 MB
  whatever the length, 15 when a cut holds packets back, against 70
  to 81 for ffmpeg and 27 to 58 for MKVToolNix. The crates that only
  read hold 6 to 7.
- **Our whole remux costs about what `matroska-demuxer` takes to read**
  the H.264 film (2.0 to 2.2 GB/s both), and is ahead of `mpeg2ts`
  reading the transport stream without writing anything (2.2 to 2.3
  against 1.5). Reading the elements alone (`webm-iterable`, 8.6 GB/s)
  shows the ceiling is far off: most of a remux here is copying bytes,
  not parsing.
- **A cut costs less than the whole file** although nothing seeks: 3.9
  to 4.1 GB/s of input against ffmpeg's 2.6 to 2.7 and mkvmerge's 2.4
  to 2.6, which go to the place by the index. On a longer file, cut
  near its end, reading from the start would lose; that was not
  measured.
- **Sizes are within 0.03% of each other.** Ours is 0.001% under the
  input and ffmpeg's; mkvmerge's is 0.02 to 0.03% smaller; where
  it saves them was not looked into.
- **Not justified by these numbers**: any ratio as a property of the
  converters. Two runs on a shared machine, rates that moved fourfold
  between them, one synthetic film per codec. Not measured at all:
  AV1, HEVC, subtitles, attachments, files larger than memory, a cold
  cache, a real disk as the limit.
- Tech debt (`STATE.md`): a quiet rerun of every time row; the
  webm to mkv row that failed once.
