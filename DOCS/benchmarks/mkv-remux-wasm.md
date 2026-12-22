# Matroska, Ogg and MPEG-TS remux in the module

**Latest** (2026-12-11, `feat/remux-slice`, the fast module under node 26, two rounds on a machine in use): `remux` reads a 946 MB Matroska film through in 0.36 to 0.38 s holding 17 MB of the module's memory, and `writeTo` writes it as MP4 in 0.7 to 0.9 s more (26 MB at the end); two hours of 480p (973 MB, 553,500 packets) take 0.43 to 0.46 s and 55 MB, a gigabyte of VP8 into WebM 0.34 to 0.41 s and 17 MB, twelve hours of Opus into M4A 0.43 s and 61 MB, half a gigabyte of MPEG-TS into Matroska 0.33 to 0.35 s and 15 MB. `convert` in the same module crashes on the two films of 6.5 Mb/s (out of memory at 4.8 GB of the process) and takes 3.9 GB of the module's memory for the third. Every file written is the command line's, byte for byte. `ffmpeg -c copy`, natively, takes 0.4 to 1.7 s in 69 to 105 MB.

## Purpose

What `sublime.remux` costs for a container without an index, where the
file has to be read through: the time to read a gigabyte a slice at a
time and write the new file, and what the module and the process hold
while they do. The question is LimeKit's: videos of up to 1.5 GB in
Matroska, WebM and MPEG-TS, on phones, which `convert` cannot hold.

## Reference

There is none that runs in a page: FFmpeg built for WebAssembly was not
measured. Two lines stand beside ours for scale, neither a gate:

- `convert` in the same module, the file whole in its memory: what
  `remux` replaces.
- `ffmpeg` 8.1.3 `-c copy`, natively, from a file to a file. It reads
  and writes with the kernel's calls and no JavaScript between; the
  native comparison of our own demuxers and muxers with it is
  `mkv-remux.md` and `ogg-remux.md`.

## Method

`bench/pairs/mkv-remux-wasm.sh <directory> 2` over the files
`scripts/remux-large.sh <directory> make` writes with ffmpeg (synthetic
pictures with noise, a tone or pink noise for sound):

| File | What | Bytes |
|---|---|---|
| `film-1080p.mkv` | 20 minutes of 1080p H.264 at 6.5 Mb/s with B-frames, AAC; 36,000 pictures of 27 KB on average | 992,134,722 |
| `long-480p.mkv` | two hours of 480p H.264 at 1 Mb/s, AAC; 216,000 pictures and 337,500 packets of sound | 1,020,236,608 |
| `web-720p.mkv` | 20 minutes of 720p VP8 at 6.5 Mb/s, Opus | 1,006,043,383 |
| `podcast.opus` | twelve hours of Opus at 64 kb/s | 305,518,848 |
| `broadcast.ts` | the film's first ten minutes as a transport stream | 520,597,756 |

Each copy runs in a process of its own (`bench/pairs/mkv-remux-wasm.mjs`,
the fast module, `sublime-fast.wasm`), the input in the page cache, the
output written to a file on the same drive:

- **`remux`, behind `read`**: the file stays on disk behind
  `{ size, read }` (node's `readSync`). The first pass measures
  ("scan"); `writeTo` reads the file again and writes the new one.
- **`remux` of a `Blob`**: the file as a `Blob` on disk
  (`fs.openAsBlob`); the new file is a `Blob` of pieces, then read out
  to a file. Node keeps the bytes of a `Blob` it is given in memory,
  where a browser has a store for them, so the process's size in this
  row is node's, not a page's; the count of slices is the row's point.
- **`convert`**: the file read whole and converted in the module's
  memory.

The module's memory is the size of its `WebAssembly.Memory` (it only
grows); the process's is the largest resident size `time` saw, node's
own 75 MB included.

## Results

### 2026-12-11, `feat/remux-slice`

Times are the two rounds; memory is the same in both.

| Copy | `remux` behind `read`: scan, then `writeTo` | Read | Module's memory after the scan, at the end | Process | `remux` of a `Blob`: made, read out; slices of the source | `convert` in the module | `ffmpeg -c copy` |
|---|---|---|---|---|---|---|---|
| `film-1080p.mkv` -> mp4 (946 MB) | 0.36 to 0.38 s, then 0.71 to 0.93 s | 237 reads a pass, the file once a pass | 17.1 MB, 26.3 MB | 204 to 245 MB | 0.70 to 0.74 s, 1.4 to 1.5 s; 36,000 slices, 97.9% of the file | crashes (out of memory; the process at 4.86 GB) | 0.51 to 0.56 s, 74 MB |
| `long-480p.mkv` -> mp4 (973 MB) | 0.43 to 0.46 s, then 0.78 to 0.85 s | 244 reads a pass | 55.4 MB, 66.8 MB | 236 to 267 MB | 1.19 s, 2.6 s; 73,842 slices, 50.0% | 2.7 to 3.4 s in all; 3.87 GB of the module, 6.46 GB of the process | 1.55 to 1.74 s, 105 MB |
| `web-720p.mkv` -> webm (959 MB) | 0.34 to 0.41 s, then 0.64 to 0.70 s | 240 reads a pass | 17.0 MB, 44.9 MB | 210 to 245 MB | 0.72 to 0.73 s, 1.4 to 1.5 s; 36,000 slices, 97.5% | crashes (the process at 4.72 GB) | 0.44 to 0.48 s, 69 MB |
| `podcast.opus` -> m4a (291 MB) | 0.43 s, then 0.50 s | 73 reads a pass | 61.4 MB, 78.2 MB | 225 to 228 MB | 0.67 to 0.69 s, 0.08 s; no slices | 0.94 to 0.98 s; 1.52 GB of the module, 2.17 GB of the process | does not write Opus into M4A |
| `broadcast.ts` -> mkv (497 MB) | 0.33 to 0.35 s, then 0.47 to 0.48 s | 125 reads a pass | 14.9 MB, 25.6 MB | 203 MB | 0.73 s, 0.12 s; no slices | 1.12 s; 2.02 GB of the module, 3.32 GB of the process | 0.40 to 0.41 s, 79 MB |

- The files `remux` wrote (behind `read` and as a `Blob`), the file
  `convert` wrote in the module where it could, and the command line's
  `sublime convert` have one SHA-256 for each copy. ffmpeg's files
  differ, as another muxer's do.
- The module never held more than 8,388,608 bytes of a source at once:
  two slices of 4 MiB.
- What the module holds beside them is the new file's index: an MP4's
  sample tables (55 MB with the window for 553,500 packets, 61 MB for
  the 2.16 million of twelve hours of Opus), Matroska's cues (under a
  megabyte). The memory at
  the end is higher than after the scan because the second pass makes
  the bytes the first only counted, 4 MiB at a time.
- The process's 200 to 270 MB behind `read` is node's 75 MB and the
  4 MiB buffers the test's `read` allocates for each read, not yet
  collected.
- With a `Blob`, the film's pictures are slices of the source (36,000 of
  them, one a picture) and 20 MB goes through the module; of two hours
  at 1 Mb/s the pictures of 4 KB and more are slices (73,842) and
  489 MB goes through. `sliceBytes: 1024` makes all 216,000 pictures
  slices (87.7%, 120 MB through); `16384` makes 2,400 (4.5%). An Ogg
  file and a transport stream have no slices: their packets lie in
  pieces.
- `probe` of the same files read 0.27 to 2.1 MB of each, in 0.5 to
  8 ms.

commit: 4e074f9 (the copies), with the modules built by
`scripts/check-wasm.sh`
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K, files on btrfs on an NVMe drive
load average at the end of the run: 5.78 6.14 7.49 (the machine was in use)

Not measured: a browser. Node's file calls stand in for `File.slice`
and for whatever the page writes to, a phone's storage is slower than
this drive, and what a browser's `Blob` store makes of 36,000 or 74,000
slices and of hundreds of megabytes handed to it was not seen.
