# Opening a file for its packets in the module

**Latest** (2026-12-21, `feat/demuxer`, one round on a machine in use): `openDemuxer` opens an hour of 1080p H.264 with AAC (2.2 GB) in 13 ms under node and 21 ms in Chrome from three reads and 3.5 MB of the file; the same hour in 1,800 fragments in 0.16 to 0.36 s under node and 0.6 to 2.8 s in Chrome, from 1,801 reads and 7 MB. The video track's index (108,000 samples) is 3.0 MB of typed arrays and takes 5 ms with the container's flags, 0.03 to 0.43 s with its 1,800 key samples read (1.4 s on a page's main thread in Chrome), 0.6 to 2 s with every sample read (the file read through). Packets are read at 40,000 (Chrome) to 130,000 (node) a second, 0.8 to 2.5 GB/s. The module holds 16 MB after opening and 31 MB at most.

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
