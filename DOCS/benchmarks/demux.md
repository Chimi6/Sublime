# Opening a file for its packets in the module

**Latest** (2026-12-21, `feat/demuxer-mkv-ts`, one round on a very busy machine): an hour of 1080p in Matroska (2.1 GB) opens lazily in 1.5 ms under node and 9 to 90 ms in Chrome, with its 1,800 key times from the Cues and a key frame from its middle in 2 ms (node) to 52 to 332 ms (Chrome); read through for its whole index in 1.5 s by the module itself (node, `{ size, read }`; a transport stream of the same hour in 3.6 s) and in 6.6 to 31 s in Chrome, where the `Blob` alone took 5 to 19 s to read that day. The module holds 20 MB after the pass, 28 MB at most.

**Before** (2026-12-21, `feat/demuxer`, one round on a machine in use): `openDemuxer` opens an hour of 1080p H.264 with AAC (2.2 GB) in 13 ms under node and 21 ms in Chrome from three reads and 3.5 MB of the file; the same hour in 1,800 fragments in 0.16 to 0.36 s under node and 0.6 to 2.8 s in Chrome, from 1,801 reads and 7 MB. The video track's index (108,000 samples) is 3.0 MB of typed arrays and takes 5 ms with the container's flags, 0.03 to 0.43 s with its 1,800 key samples read (1.4 s on a page's main thread in Chrome), 0.6 to 2 s with every sample read (the file read through). Packets are read at 40,000 (Chrome) to 130,000 (node) a second, 0.8 to 2.5 GB/s. The module holds 16 MB after opening and 31 MB at most.

## Purpose

What `sublime.openDemuxer` costs on the file LimeKit's Video Studio
plans for: an hour of 1080p. The time to open it (its index read), the
time and the reads each level of sample flags adds, how fast packets
come out of `read`, and what the module and the index hold.

## Reference

None is a gate. WebCodecs has no demuxer, which is why this is here;
the usual one in a page is mp4box.js, not measured. The index is held
to ffprobe's packets and ffmpeg's trace of their headers by the tests,
not here.

## Method

Two files made by ffmpeg 8.1.3: `testsrc2` at 1920 by 1080, 30 frames a
second, an hour, x264 `ultrafast` at 5 Mb/s with a key picture every 60
frames, and a 48 kHz sine as AAC at 128 kb/s, the index first
(`hour.mp4`, 2,316,854,309 bytes); and the same streams copied into
fragments at every key picture (`hour-fragmented.mp4`, 1,800 fragments).

- Under node 26: `SUBLIME_DEMUX_LARGE=<file> node --expose-gc
  wasm/demux.mjs <module>`, the fast module, on a module instance of its
  own. Each file twice: as a `Blob` (`fs.openAsBlob`), and through
  `{ size, read }` over `readSync`, which also counts the reads.
- In Chrome for Testing 158, headless: `node
  bench/pairs/demux-browser/run.mjs <directory> hour.mp4,hour-fragmented.mp4
  fast worker,page time`. The page fetches the file into a `Blob` first
  (not timed), then opens it in a dedicated worker or on the page itself.
- Packets are read 60 at a time (two seconds of pictures), the first
  20,000 of each track.

The machine: Linux, x86_64, Intel Core i7-13700K, 24 threads; other
builds were running, so the times are upper bounds and the spread
between two lines of one kind is noise.

## Results

2026-12-21, `feat/demuxer`.

| | node, `{ size, read }` | node, `Blob` | Chrome, worker | Chrome, page |
|---|---|---|---|---|
| `hour.mp4`: open | 12.7 ms (3 reads, 3.5 MB) | 13.3 ms | 22 ms | 21 ms |
| `hour-fragmented.mp4`: open | 155 ms (1,801 reads, 7.0 MB) | 362 ms | 2,831 ms | 573 ms |
| video index, flags from `container` | 5.5 ms (no reads) | 4.6 ms | 8 ms | 8 ms |
| video index, flags from `keys` | 27.5 ms (1,802 reads, 0.9 MB) | 268 ms | 425 ms | 1,386 ms |
| video index, flags from `all` | 1,892 ms (554 reads, 2,194 MB) | 2,037 ms | 1,867 ms | 1,937 ms |
| audio index (168,751 samples), any flags | 6 to 10 ms | 6 to 10 ms | 6 to 9 ms | 6 to 11 ms |
| video packets a second (MB/s) | 126,602 (2,527) | 56,317 (1,124) | 41,102 (820) | 39,956 (797) |
| audio packets a second | 289,245 | 138,924 | 88,357 | 77,789 |

Memory, `hour.mp4`:

| | bytes |
|---|---|
| the module, after opening | 16.1 MB (it starts at 1.8 MB; the index is 25 bytes a sample, 6.9 MB, the rest what reading `moov` took and the allocator keeps) |
| the module, at most (an index being made) | 31.1 MB |
| the video track's `SampleIndex` | 3.0 MB (29 bytes a sample and `keyframes`) |
| the audio track's `SampleIndex` | 5.3 MB |
| node's process over where it started, `{ size, read }` | 3 MB |

In Chrome every sample of every fixture was also decoded with WebCodecs
from what the demuxer gives (`run.mjs` with its default mode, the small,
fast and threaded loaders, in a worker and on the page): H.264, AV1, VP9
and AAC configure with `codecString` and `description` and give every
frame, in order, from the start and from each sync sample (flag 1);
starting at a sample with flag 2 (an H.264 recovery point, which the
file lists as a sync sample) Chrome answers "Decoding error", as the
flag says it may. Chrome on Linux has no HEVC decoder
(`isConfigSupported` is false for `hvc1.2.4.L30.90`), so HEVC's packets
were held to ffmpeg's trace only.

## Matroska and MPEG-TS: a file read through for its index

2026-12-21, `feat/demuxer-mkv-ts` (from main at 1.7.1).

The same streams as `hour.mp4` (one minute of them encoded as above and
copied sixty times over with `ffmpeg -stream_loop 59 -c copy`) in
Matroska (`hour.mkv`, 2,144,068,199 bytes, a cue at every key picture,
1,800 of them) and in a transport stream (`hour.ts`,
2,220,632,124 bytes): 108,000 pictures and 168,781 AAC frames each.
These containers keep no index of their samples, so `openDemuxer` reads
the file through once (the "pass"), or, opened with `index: "lazy"`,
reads the header and a Matroska file's Cues and the rest as it is asked.

Run as above, the fast module. Chrome's run also reads the whole `Blob`
4 MiB at a time with nothing done to the bytes ("the Blob alone"): what
a pass cannot beat. **The machine was far busier than for the tables
above** (a load average of 40 to 53 on 24 threads, from other builds):
Chrome read the `Blob` at 90 to 420 MB/s where the run above saw
1.1 GB/s, and node's own `Blob` took 7 to 15 s to read alone. So the
lines to go by are node's `{ size, read }`, which is the module's own
cost, and each pass against the `Blob` alone beside it.

| `hour.mkv` | node, `{ size, read }` | node, `Blob` | Chrome, worker | Chrome, page |
|---|---|---|---|---|
| the `Blob` alone | | 7 to 15 s | 18.6 s | 5.0 s |
| lazy: open | 1.5 ms (4 reads, 1.0 MB) | 14 ms | 62 to 90 ms | 9 ms |
| lazy: 1,800 key times from the Cues | 0.1 ms | 0.1 ms | 0.5 to 3 ms | 0.7 ms |
| lazy: 30 packets from the middle key (`readAt`) | 1.9 ms (4 reads, 1.0 MB) | 19 ms | 71 to 332 ms | 52 ms |
| lazy: the first 60 packets (`read`) | 1.0 ms (2 reads, 2.1 MB) | 11 ms | 25 to 75 ms | 8 ms |
| open with the whole index (the pass) | 1,455 ms (2,048 reads, 2,044.8 MB) | 10.6 s | 20.4 to 31.3 s | 6.6 s |
| an index, any flags, once open | 9 to 14 ms | 15 to 49 ms | 12 to 24 ms | 14 to 22 ms |
| video packets a second (MB/s) | 64,271 (1,184) | 9,966 (184) | 5,557 to 5,795 (102 to 107) | 8,047 (148) |
| audio packets a second | 230,563 | 18,097 | 5,466 to 7,700 | 14,421 |

| `hour.ts` | node, `{ size, read }` | node, `Blob` | Chrome, worker | Chrome, page |
|---|---|---|---|---|
| the `Blob` alone | | 7 to 15 s | 18.9 s | 23.6 s |
| lazy: open | 1.9 ms (2 reads, 1.0 MB) | 2.8 ms | 72 ms | 25 ms |
| lazy: the first 60 packets (`read`) | 49 ms (6 reads, 2.3 MB) | 71 ms | 28 ms | 386 ms |
| open with the whole index (the pass) | 3,561 ms (2,119 reads, 2,117.8 MB) | 10.4 s | 21.7 s | 35.2 s |
| an index, any flags, once open | 11 to 98 ms | 16 to 46 ms | 12 to 213 ms | 9 to 66 ms |
| video packets a second (MB/s), put together by the module | 19,508 (359); 392 MB of the file read for 368 MB of packets | 7,318 (135) | 3,098 (57) | 2,464 (45) |
| audio packets a second, put together by the module | 48,212; 251 MB of the file read for 20,000 packets (6.5 MB: seven minutes of the stream, with its pictures between them) | 10,626 | 6,853 | 4,841 |

Memory, either file: the module holds 19 to 20 MB when the pass ends
(it starts at 1.8 MB; the index is 29 bytes a packet, 8.0 MB for
276,781, in vectors that grow by doubling, and the slice of the file
being read, 1 MiB at a time) and 27 to 28 MB at most, with an index
being handed over. The typed arrays are as above: 3.0 MB and 5.3 MB.
Node's process ends 5 MB over where it started with `{ size, read }`.

The small module's pass over `hour.mkv` took 2,440 ms with
`{ size, read }` (the fast one's 1,455 ms).

In Chrome every packet of the eleven Matroska, WebM and MPEG-TS fixtures
was decoded with WebCodecs from what the demuxer gives (the small, fast
and threaded loaders, in a worker and on the page, 66 runs that agree):
H.264 (from Matroska, from a Matroska track stored with header
stripping or deflated, and from a transport stream, converted to
length-prefixed units with an `avcC`), AV1 and VP9 (its codec string
read from the first key frame) give every frame, in order, from the
start and from each sync sample; AAC (from Matroska and from ADTS in a
transport stream), Opus, and MP3 and PCM out of laced blocks give every
packet's samples. Starting at a flag-2 sample of the open-GOP H.264
files is "Decoding error", as for MP4. HEVC is not decoded by Chrome on
Linux: its packets, from Matroska and from a transport stream, are held
to ffmpeg's copy and trace only.

- The pass is the file read once: 0.7 s a gigabyte of Matroska and
  1.7 s a gigabyte of transport stream in the module itself (node,
  `{ size, read }`), and otherwise what the `Blob` takes to read, to
  which the pass added 0.1 to 0.7 of its time here. A transport stream
  costs more than Matroska because every 188 bytes are a packet to
  parse and every access unit is copied out of them.
- Opened lazily, a Matroska file with Cues is ready in the time of an
  MP4 file, and a key frame anywhere in it is two or three reads away.
  A transport stream has no Cues: lazily it can only be played from
  its start, and anything else waits for the pass.
- A transport stream's packets cost a pass through the module (20,000
  pictures a second in node against Matroska's 64,000 read straight
  from the file), and sound read alone drags the pictures between its
  packets through with it.

## What the numbers do and do not show

- Opening costs the index's bytes and little else; a fragmented file
  costs a read a fragment, and in a browser a read of a `Blob` is a
  round trip to another process, so 1,800 of them are the half second
  to three seconds seen. A random access index (`mfra`) or a segment
  index (`sidx`) could name the fragments ahead and let them be read
  several at once; not done.
- `keys` is one small read a key sample: cheap where reads are cheap
  (a worker's `FileReaderSync`, node), a second and more on a page's
  main thread in Chrome for an hour. `all` reads the file through when
  its samples lie close together, which they do at 5 Mb/s; at ten
  times the bit rate it would read heads only, one read a sample.
- The packet rates are those of a file in the page cache. They are far
  above what a decoder takes (an hour of 30 frames a second is 108,000
  packets), so `read` is not what a player waits for.
- One round on a busy machine: a line is good to a factor of two, not
  to a percent.
