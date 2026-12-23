# The Linux download: which libc

**Latest** (2026-12-23, 1.8.0's code): linked with static glibc, the Linux
download is as fast as a local build and is still one file that runs
anywhere. Against the musl downloads of 1.8.0 it takes up to 4.1x less
processor time on x86-64 and up to 2.0x less on ARM on one thread, and 9.3x
and 7.3x less for a folder of small documents converted on many threads.

## Method

- One source (a2174c76), rustc 1.100.1, the release profile. *Download* is
  the published 1.8.0 archive. *Static* is `scripts/build-linux.sh` in
  Ubuntu 24.04 (glibc 2.39). *Local* is a plain `cargo build --release`,
  which uses the system's glibc.
- x86-64: i7-13700K, Linux 7.2.7, glibc 2.43. One thread: pinned to a P-core.
  Threads: the 16 P-core threads. ARM: a GitHub runner, 4 cores of a
  Neoverse-N2, glibc 2.39; shared, so trust the large differences.
- The versions in turn, forwards then backwards, 5 rounds (9 for the
  threaded x86-64 rows of HEIC, MP3, PNG and folders to Word, Excel and
  WebP), medians. Processor time is user plus system. Every output was the
  same, byte for byte, across the versions.
- Inputs: a generated table of 300,000 rows, generated Markdown (5 MB), a
  3000x2000 noise picture (1200x800 to HEIC), three minutes of noise and a
  tone (90 seconds on ARM). The folders: 64 Markdown files of 4 to 23 KB,
  CSV files of 20,000 rows (48; 24 on ARM), PNG files of 900x600 (the same).

## Results

Processor time in ms. "Gain" is download over static.

### One thread

| Work | x86-64 download | static | local | gain | ARM download | static | local | gain |
|---|---|---|---|---|---|---|---|---|
| CSV to JSON | 247 | 60 | 61 | 4.1x | 108 | 110 | 110 | 1.0x |
| JSON to CSV | 614 | 233 | 223 | 2.6x | 382 | 389 | 390 | 1.0x |
| CSV to XLSX | 556 | 277 | 279 | 2.0x | 549 | 436 | 437 | 1.3x |
| XLSX to CSV | 1,067 | 511 | 528 | 2.1x | 993 | 820 | 820 | 1.2x |
| CSV to ODS | 680 | 332 | 338 | 2.0x | 706 | 527 | 529 | 1.3x |
| ODS to CSV | 1,157 | 658 | 673 | 1.8x | 1,209 | 1,045 | 1,042 | 1.2x |
| Markdown to HTML | 24 | 19 | 19 | 1.3x | 31 | 31 | 32 | 1.0x |
| Markdown to DOCX | 143 | 71 | 72 | 2.0x | 234 | 116 | 117 | 2.0x |
| DOCX to text | 225 | 174 | 171 | 1.3x | 392 | 279 | 286 | 1.4x |
| HTML to Markdown | 45 | 32 | 32 | 1.4x | 56 | 49 | 50 | 1.1x |
| Markdown to PDF | 2,777 | 1,247 | 1,239 | 2.2x | 3,241 | 2,067 | 2,030 | 1.6x |
| PDF to text | 1,083 | 582 | 583 | 1.9x | 1,640 | 938 | 938 | 1.8x |
| PNG to PPM | 28 | 27 | 28 | 1.0x | 42 | 42 | 42 | 1.0x |
| PPM to PNG | 56 | 51 | 51 | 1.1x | 90 | 75 | 76 | 1.2x |
| JPEG to PPM | 35 | 32 | 32 | 1.1x | 62 | 53 | 53 | 1.2x |
| PPM to JPEG | 33 | 32 | 33 | 1.0x | 49 | 48 | 49 | 1.0x |
| WebP to PPM | 103 | 102 | 102 | 1.0x | 114 | 114 | 114 | 1.0x |
| PPM to WebP | 84 | 84 | 84 | 1.0x | 117 | 115 | 116 | 1.0x |
| HEIC to PPM | 15 | 14 | 14 | 1.1x | 19 | 19 | 19 | 1.0x |
| PPM to HEIC | 1,140 | 879 | 876 | 1.3x | 1,357 | 1,158 | 1,164 | 1.2x |
| MP3 to WAV | 101 | 92 | 92 | 1.1x | 86 | 85 | 86 | 1.0x |
| AAC to WAV | 84 | 77 | 78 | 1.1x | 66 | 64 | 64 | 1.0x |
| Opus to WAV | 299 | 289 | 293 | 1.0x | 224 | 219 | 220 | 1.0x |
| Vorbis to WAV | 110 | 107 | 107 | 1.0x | 97 | 94 | 94 | 1.0x |
| FLAC to WAV | 98 | 98 | 98 | 1.0x | 69 | 69 | 69 | 1.0x |
| WAV to MP3 | 1,564 | 1,316 | 1,327 | 1.2x | 1,483 | 1,196 | 1,201 | 1.2x |
| WAV to AAC | 640 | 613 | 620 | 1.0x | 520 | 503 | 504 | 1.0x |
| WAV to FLAC | 138 | 137 | 138 | 1.0x | 115 | 115 | 116 | 1.0x |

### Many threads

x86-64 on 16 threads, ARM on 4.

| Work | x86-64 download | static | local | gain | ARM download | static | local | gain |
|---|---|---|---|---|---|---|---|---|
| PPM to PNG | 96 | 57 | 57 | 1.7x | 127 | 81 | 81 | 1.6x |
| PPM to HEIC | 2,129 | 910 | 918 | 2.3x | 2,657 | 1,184 | 1,192 | 2.2x |
| WAV to MP3 | 2,642 | 1,545 | 1,525 | 1.7x | 1,748 | 1,267 | 1,280 | 1.4x |
| CSV to XLSX | 559 | 283 | 283 | 2.0x | 548 | 436 | 435 | 1.3x |
| XLSX to CSV | 1,062 | 512 | 528 | 2.1x | 991 | 816 | 819 | 1.2x |
| PPM to WebP | 122 | 123 | 122 | 1.0x | 118 | 115 | 114 | 1.0x |
| WAV to FLAC | 185 | 179 | 179 | 1.0x | 129 | 126 | 126 | 1.0x |
| Markdown folder to DOCX | 342 | 37 | 38 | 9.3x | 367 | 50 | 51 | 7.3x |
| Markdown folder to HTML | 17 | 11 | 12 | 1.5x | 27 | 12 | 13 | 2.2x |
| CSV folder to JSON | 964 | 224 | 228 | 4.3x | 196 | 176 | 175 | 1.1x |
| CSV folder to XLSX | 2,502 | 992 | 998 | 2.5x | 1,248 | 705 | 705 | 1.8x |
| PNG folder to WebP | 764 | 707 | 697 | 1.1x | 399 | 356 | 357 | 1.1x |

Wall time gains as much: HEIC writing 324 to 139 ms, the Markdown folder 59
to 7 ms.

### Size, memory, startup

| | musl | static glibc |
|---|---|---|
| x86-64 binary (bytes) | 8,690,056 | 9,835,392 |
| x86-64 archive | 4,263,502 | 4,815,426 |
| ARM binary | 7,223,176 | 8,153,032 |
| ARM archive | 3,971,978 | 4,374,542 |
| `sublime version`, x86-64 (ms, spawn included) | 0.21 | 0.27 (local build 0.43) |

glibc keeps an arena of memory for each thread: peak memory grows by 1 to
4 MB, by 12 MB (29 to 41) in the PNG folder to WebP and by 13 MB (68 to 81)
reading ODS, as in a local build.

## The ways out

1. **Static glibc: taken.** As fast as the local build in every row; the
   differences between the two are noise.
2. **Dynamic glibc, built on an old system.** The same speed, since it is
   the local build, but no Alpine and no scratch container, which have no
   glibc. Built on Ubuntu 24.04 it needs glibc 2.35, and Debian 8, CentOS
   6 and 7 refused it.
3. **musl with another `memcpy`** (a C one linked over musl's, as an
   experiment). It wins back CSV to JSON (62 ms) and JSON to CSV, but a
   part only elsewhere: PDF to text 963 ms against 581, Markdown to PDF
   1,836 against 1,247. With threads it does nothing for HEIC, MP3, PNG or
   the Markdown folder (340 ms against 37): that is musl's allocator, one
   lock for every thread. Both would need replacing, each with `unsafe`
   code or a dependency.
4. **Fewer small copies in our own loops.** Tried on CSV to JSON (short
   fields copied as fixed blocks, in safe code): musl 248 to 65 ms, glibc
   61 to 64. So it only makes up for musl, one converter at a time; not
   kept. ARM's musl shows it too: its `memcpy` is a good one, CSV to JSON
   gains nothing there, and the allocator's rows gain as on x86-64.

## Where it runs

The same thirteen conversions (threads, a folder, standard input among them)
gave the same bytes in each:

- x86-64: Fedora 44, Alpine 3.23, Debian 8, CentOS 6 and 7, BusyBox (musl);
  four of them in a scratch container with a read-only root.
- ARM, on the runner: Ubuntu 24.04, Alpine 3.23, Debian 8, CentOS 7,
  BusyBox. Under qemu as a Cortex-A53 (ARMv8.0), too.
- A kernel without newer system calls, imitated with a seccomp filter that
  answers `ENOSYS` to 38 of them, nearly all later than Linux 3.4
  (`getrandom`, `statx`, `rseq`, `clone3`, `copy_file_range`): x86-64 all
  thirteen, ARM three under qemu. glibc 2.39 itself asks for Linux 3.2
  (x86-64) or 3.7 (ARM).
- x86-64 with glibc told there is no SSE3 or later, AVX or fast `rep movsb`.
- Not tried: a real old kernel, and an ARM kernel with 64 KB pages (the
  file is laid out for them, which the build script checks).

What static glibc cannot do alone is look up names (hosts, users), load
locales and convert with `iconv`. Sublime does none of it: the binary has
no `getaddrinfo`, `getpw*` or `iconv_open` in it, and traced over six
conversions with a German locale set it opened no locale, `gconv`, name
service or library file.

## Windows

The download took its C runtime from `VCRUNTIME140.dll`, which a fresh
Windows may not have. It is linked in since (`+crt-static`), and the release
fails if an import of it comes back (`scripts/windows-imports.py`).
8,260,608 bytes against 8,086,016; the archive 4.01 MB against 3.92.

GitHub's Windows Server 2025 runners, 4 threads, medians: 7 rounds on an
EPYC 7763, then 21 on an EPYC 9V45, where cycles were counted too (Windows
counts processor time in steps of 16 ms). The same bytes from both binaries.

| Work | 7763, download | static | 9V45, download | static |
|---|---|---|---|---|
| CSV to JSON (ms of processor time) | 156 | 141 | 78 (213 Mcycles) | 94 (245) |
| XLSX to CSV | 1,078 | 1,109 | 609 (1,590) | 609 (1,569) |
| 64 Markdown files to DOCX | 234 | 250 | 141 (365) | 125 (359) |
| PPM to HEIC, 1200x800 | 1,875 | 1,891 | 1,016 (2,638) | 1,016 (2,637) |
| WAV to MP3, 40 s | 922 | 1,438 | 766 (1,883) | 719 (1,865) |

The same speed, but for CSV to JSON on the 9V45: 15% more cycles, not seen
on the 7763. The cause was not looked for; `memcpy` now comes from the
compiler's library and not from the installed DLL. MP3's 1,438 did not come
back: its wall time was the same (401 and 397 ms) and so are the cycles.

**The heap with threads.** Windows' one process heap does not do as musl's
did. 64 Markdown files to DOCX, `--jobs 1` against four: 156 to 234 ms of
processor time, and 151 to 79 ms of wall time. 24 CSV files to XLSX: 1,000
to 1,594, and 1,008 to 438. The machine's four are two cores with two
threads each, which can account for the growth. More than four threads were
not tried.

## macOS

Not timed. Both `memcpy` and the allocator come from libSystem, and a local
build uses the same: no difference between download and local build is
possible there. Worth one run of the Markdown folder on many threads, for
the allocator.
