# Ogg remux (Opus, FLAC)

**Latest** (2026-12-10, `feat/ebml-ogg-ts`, second run, on a shared machine: a 286 MB Opus podcast is written again as Ogg at 650.3 to 658.7 MB/s against the `ogg` crate's 265.3 to 266.7 and ffmpeg's 103.4 to 105.6 (PASS), into Matroska at 1123.9 against mkvmerge's 185.1 and ffmpeg's 100.7 (PASS) and back at 797.4 against mkvextract's 333.8 and ffmpeg's 93.4 (PASS); a 288 MB FLAC album goes into Ogg at 648.3 against ffmpeg's 810.4, out of it at 969.1 against 1044.4, and through it at 798.7 against 1019.9 (FAIL, all three, in both runs); peak memory 4.8 to 5.3 MB against the crate's 5.6 to 6.1, ffmpeg's 68 and MKVToolNix's 30 to 47 (PASS throughout).)

## Purpose

Moving the packets of an Ogg file from one wrapper to another without
decoding them: `.opus` and `.ogg` into each other and into themselves,
Opus into Matroska audio and back, a FLAC file into Ogg FLAC and back.
The Opus shape is the hard one for a remuxer: a podcast is packets of
about 160 bytes, 50 a second, so a megabyte holds some 6,500 of them
and the time goes to the work done per packet (lacing, page headers,
counting samples from the TOC byte), not to copying. FLAC is the other
shape: frames of about 5 KiB, where the time goes per byte.

## Reference

`ffmpeg` 8.1.3 (`-c copy`), run as a process and timed as ours is, for
every direction. Beside it:

- the `ogg` crate 0.9.2, compiled into the bench binary
  (`bench/src/pairs/media.rs`), where both ends are Ogg: `PacketReader`
  to `PacketWriter`, every packet written with its stream's serial
  number, its page's granule position, and the page and stream ends
  where the input had them. It is a real Ogg remux, and a narrower job
  than ours: it does not know what codec the packets are, reads no
  tags, and counts no samples;
- MKVToolNix v104.0 where one end is Matroska: `mkvmerge` into it,
  `mkvextract` out of it.

The gate of a row is the faster of the references that ran in it.
`flac --ogg` and `flac -d` decode and encode again, which is another
job, and are not run; the FLAC rows into and out of Ogg have ffmpeg
alone. The `oggz` tools (`oggz-rip`, `oggz-validate`) would be a third
reference and a checker; they are not installed on this machine.

## Pass lines

- Each direction: not slower than the faster of its references.
- Peak memory: no more than the leaner of them.

## Method

**Machine.** Recorded with each results block from the harness's
machine line: an i7-13700K (24 logical processors), 31 GB of memory,
Linux 7.2.7, files on btrfs on an NVMe drive. The machine was shared
with other builds; the load averages are with each block.

**Inputs** (`bench/pairs/media-inputs.bash`, made once under
`$SUBLIME_BENCH_DATA/media`, never committed). Synthetic sound (pink
noise under a 180 Hz tone switched on and off three times a second),
encoded whole by ffmpeg:

| File | What | Size | Length |
|---|---|---|---|
| `podcast.opus` | Opus, stereo, 20 ms packets, libopus asked for 96 kb/s (it spent about 64 on this sound), with title, artist, album, date and genre | 299,956,454 bytes (286.1 MB) | 10 h 20 min |
| `podcast.ogg` | a copy of `podcast.opus` under the other name | the same | the same |
| `podcast.mka` | `podcast.opus` copied into Matroska by ffmpeg | 310,410,410 bytes (296.0 MB) | the same |
| `album.flac` | 16-bit 44.1 kHz stereo FLAC, ffmpeg's encoder at its default level | 301,654,029 bytes (287.7 MB) | 89 min |
| `album.oga` | `album.flac` copied into Ogg by ffmpeg | 303,010,423 bytes (289.0 MB) | 89 min |

The podcast is ten hours long because 300 MB of Opus is: the "300 MB
Opus podcast" is 286 MB in the units of these tables. A ten-minute
clip repeated by stream copy (`ffmpeg -stream_loop`) was tried first
and dropped: every repeat leaves the page positions behind the packets
(opusinfo: "Sample count ahead of granule"), and a damaged input says
little about a remuxer.

`opus -> ogg`, `ogg -> opus` and `opus -> opus` are the same bytes in
and the same work; they differ in the names, and each is a path of its
own in the converter, so each has its rows.

**Commands.**

    sublime convert -q IN OUT              (--strip-metadata; --start 600 --end 1200)
    ffmpeg -hide_banner -loglevel error -y -i IN -c copy OUT
        (-f ogg for .oga out, -f flac for .flac out, -map_metadata -1, -ss 600 -to 1200 before -i)
    sublime-bench ogg-remux ogg-remux IN OUT       (the ogg crate)
    mkvmerge -q -o OUT.mka IN.opus
    mkvextract -q IN.mka tracks 0:OUT.opus

**Statistics.** `bench/run.sh ogg-remux`: the commands of a row are
run in turn, five rounds, and each one's median wall clock of the
whole process is reported (`alternated`, from the audio pairs). Peak
resident memory is GNU `time`'s, of the last round. Every command is
pinned to the fastest core (`bench_pin=core`).

**Page cache.** Each input is read through once before its rows.
Outputs are written into the page cache and removed before each
command runs; nothing waits for the disk.

**Throughput** is the input file's bytes over the wall clock. For the
cut row that is the whole 286 MB although the cut needs the first 20
minutes of 620: the row's rate is not a rate of copying, and is there
for the comparison beside it only.

**Checks** (`SUBLIME_BENCH_CHECK=1 bench/run.sh ogg-remux`, nothing
timed): each direction's output is put to the tools that read it; the
table is under Correctness.

## Threats to validity

- Files are read from and written to the page cache, on a machine
  with other builds running. Unlike the film pair's, these rows
  repeated: the two runs agree within 2% on every Opus row, within
  11% on the rows through Matroska, and within 15% on the FLAC rows
  (ffmpeg's ogg to flac read 1217.7 and 1044.4).
- One machine, one file system, one kernel.
- One core for every command. ffmpeg reads and writes on threads of
  its own, which one core makes take turns; with 6,500 packets to the
  megabyte that hand-over is likely much of its Opus time. No row
  gives it more cores, so its Opus rates here are a floor for it.
- Synthetic sound, one bit rate, one packet length (20 ms), one
  stream. A real podcast at 32 kb/s mono has packets half the size and
  costs more per byte; music at 160 kb/s less. No Vorbis, no chained
  or multiplexed file, no cover picture (a large comment header).
- The `ogg` crate does less than ours (Reference): being ahead of it
  is not like for like in its favour.
- Memory is the last round's, not a median.

## Correctness

2026-12-10, commit 31db21e, the outputs of the same binary the runs
timed. Sound decodes fast, so every output is decoded whole
(`ffmpeg -v error -i OUT -f null -`). The stream MD5s
(`ffmpeg -v error -i X -map 0 -c copy -f streamhash -hash md5 -`) are
of the whole files.

| Direction | Check | Result | Seen |
|---|---|---|---|
| opus -> ogg, opus podcast | stream MD5s equal the input's | PASS | 5e0d6710162d804c3390bb39fb90ca81 |
| opus -> ogg, opus podcast | opusinfo: no warnings, no errors | PASS | Playback length: 620m:00.000s |
| opus -> ogg, opus podcast | ogginfo: no warnings, no errors | PASS | Playback length: 620m:00.000s |
| opus -> ogg, opus podcast | ffmpeg decodes the whole output without a message | PASS | nothing printed |
| opus -> opus, opus podcast | stream MD5s equal the input's | PASS | 5e0d6710162d804c3390bb39fb90ca81 |
| opus -> opus, opus podcast | opusinfo: no warnings, no errors | PASS | Playback length: 620m:00.000s |
| opus -> opus, opus podcast | ogginfo: no warnings, no errors | PASS | Playback length: 620m:00.000s |
| opus -> opus, opus podcast | ffmpeg decodes the whole output without a message | PASS | nothing printed |
| ogg -> opus, opus podcast | stream MD5s equal the input's | PASS | 5e0d6710162d804c3390bb39fb90ca81 |
| ogg -> opus, opus podcast | opusinfo: no warnings, no errors | PASS | Playback length: 620m:00.000s |
| ogg -> opus, opus podcast | ogginfo: no warnings, no errors | PASS | Playback length: 620m:00.000s |
| ogg -> opus, opus podcast | ffmpeg decodes the whole output without a message | PASS | nothing printed |
| opus -> opus, `--strip-metadata` | stream MD5s equal the input's | PASS | 5e0d6710162d804c3390bb39fb90ca81 |
| opus -> opus, `--strip-metadata` | opusinfo: no warnings, no errors | PASS | Playback length: 620m:00.000s |
| opus -> opus, `--strip-metadata` | no tag of the input is left (ffprobe format_tags and stream_tags) | PASS | input: TAG:title=Bench podcast TAG:artist=Sublime bench TAG:album=Synthetic TAG:date=2026 TAG:genre=Podcast; output:  |
| opus -> opus, 600 s to 1200 s | decodes to exactly 28800000 samples | PASS | ours 28800000 samples; ffmpeg's cut (`-ss -to -c copy`) 28800648 samples |
| opus -> opus, 600 s to 1200 s | opusinfo: no warnings, no errors | PASS | Playback length: 10m:00.000s |
| opus -> opus, 600 s to 1200 s | ffmpeg decodes the whole cut without a message | PASS | nothing printed |
| opus -> mkv, opus podcast | stream MD5s equal the input's | PASS | 5e0d6710162d804c3390bb39fb90ca81 |
| opus -> mkv, opus podcast | mkvmerge -J: no errors, no warnings | PASS | 0 errors, 0 warnings, 1 tracks |
| opus -> mkv, opus podcast | mkvinfo reads it | PASS | 52 lines |
| opus -> mkv, opus podcast | ffmpeg decodes the whole output without a message | PASS | nothing printed |
| mkv -> opus, opus podcast | stream MD5s equal the input's | PASS | 5e0d6710162d804c3390bb39fb90ca81 |
| mkv -> opus, opus podcast | opusinfo: no warnings, no errors | PASS | Playback length: 620m:00.000s |
| mkv -> opus, opus podcast | ffmpeg decodes the whole output without a message | PASS | nothing printed |
| flac -> ogg, flac album | stream MD5s equal the input's | PASS | ee4380062d6652723e706082f8654aee |
| flac -> ogg, flac album | ogginfo: no warnings, no errors | PASS | Playback length: 89m:00.000s |
| flac -> ogg, flac album | ffmpeg decodes the whole output without a message | PASS | nothing printed |
| flac -> ogg, flac album | flac -t passes | PASS | nothing printed |
| ogg -> flac, flac album | stream MD5s equal the input's | PASS | ee4380062d6652723e706082f8654aee |
| ogg -> flac, flac album | ffmpeg decodes the whole output without a message | PASS | nothing printed |
| ogg -> flac, flac album | flac -t passes | PASS | nothing printed |
| ogg -> ogg, flac album | stream MD5s equal the input's | PASS | ee4380062d6652723e706082f8654aee |
| ogg -> ogg, flac album | ogginfo: no warnings, no errors | PASS | Playback length: 89m:00.000s |
| ogg -> ogg, flac album | ffmpeg decodes the whole output without a message | PASS | nothing printed |
| ogg -> ogg, flac album | flac -t passes | PASS | nothing printed |

Load average 10.9 before the checks and 11.0 after. Every check
passed.

- **The cut is exact**: 600 s at 48 kHz is 28,800,000 samples, and
  ours decodes to that
  (`ffmpeg -v error -i OUT -f s16le -ac 1 - | wc -c`, two bytes a
  sample). ffmpeg's `-ss 600 -to 1200 -c copy` decodes to 648 more
  (13.5 ms): it starts and stops at packets.
- What "no warnings, no errors" means here: no line of the tool's
  output holds `warning`, `error`, `invalid`, `corrupt` or `missing`
  in any case, and the tool states a playback length.
- Not checked: `oggz-validate` (not installed); `opusinfo` on the
  `.mka`'s extraction by another tool; playback in a player.

## Results

### 2026-12-10, `feat/ebml-ogg-ts`, second run

| Target | Ours | Reference 1 | Reference 2 | Result |
|---|---|---|---|---|
| opus -> ogg, opus podcast (286.1 MB): throughput (MB/s of input) [cpu 8] | 650.3 | 105.6 (ffmpeg) | 265.3 (ogg crate) | PASS |
| opus -> ogg, opus podcast: peak memory (MB) | 5.2 | 68.0 (ffmpeg) | 5.8 (ogg crate) | PASS |
| [extra] opus -> ogg, opus podcast: output size (% of the input) | 100.000 | 100.000 (ffmpeg) | 100.000 (ogg crate) | n/a |
| opus -> opus, opus podcast (286.1 MB): throughput (MB/s of input) [cpu 8] | 653.3 | 103.4 (ffmpeg) | 265.8 (ogg crate) | PASS |
| opus -> opus, opus podcast: peak memory (MB) | 4.8 | 68.2 (ffmpeg) | 5.6 (ogg crate) | PASS |
| [extra] opus -> opus, opus podcast: output size (% of the input) | 100.000 | 100.000 (ffmpeg) | 100.000 (ogg crate) | n/a |
| ogg -> opus, opus podcast (286.1 MB): throughput (MB/s of input) [cpu 8] | 658.7 | 103.6 (ffmpeg) | 266.7 (ogg crate) | PASS |
| ogg -> opus, opus podcast: peak memory (MB) | 5.1 | 67.9 (ffmpeg) | 5.8 (ogg crate) | PASS |
| [extra] ogg -> opus, opus podcast: output size (% of the input) | 100.000 | 100.000 (ffmpeg) | 100.000 (ogg crate) | n/a |
| [extra] opus -> opus, opus podcast (286.1 MB), `--strip-metadata`: throughput (MB/s of input) [cpu 8] | 661.8 | 106.6 (ffmpeg -map_metadata -1) | n/a | n/a |
| [extra] opus -> opus, opus podcast, `--strip-metadata`: peak memory (MB) | 4.8 | 68.2 (ffmpeg -map_metadata -1) | n/a | n/a |
| [extra] opus -> opus, 600 s to 1200 s of the opus podcast (286.1 MB) (`--start 600 --end 1200`): throughput (MB/s of the whole input) [cpu 8] | 23114.2 | 2544.1 (ffmpeg -ss -to) | n/a | n/a |
| [extra] opus -> opus, 600 s to 1200 s of the opus podcast: peak memory (MB) | 4.8 | 68.4 (ffmpeg -ss -to) | n/a | n/a |
| opus -> mkv (`.mka`), opus podcast (286.1 MB): throughput (MB/s of input) [cpu 8] | 1123.9 | 100.7 (ffmpeg) | 185.1 (mkvmerge) | PASS |
| opus -> mkv (`.mka`), opus podcast: peak memory (MB) | 5.3 | 68.5 (ffmpeg) | 46.8 (mkvmerge) | PASS |
| [extra] opus -> mkv, opus podcast: output size (% of the input) | 103.463 | 103.485 (ffmpeg) | 101.050 (mkvmerge) | n/a |
| mkv (`.mka`) -> opus, opus podcast (296.0 MB): throughput (MB/s of input) [cpu 8] | 797.4 | 93.4 (ffmpeg) | 333.8 (mkvextract) | PASS |
| mkv (`.mka`) -> opus, opus podcast: peak memory (MB) | 5.3 | 68.1 (ffmpeg) | 30.1 (mkvextract) | PASS |
| [extra] mkv -> opus, opus podcast: output size (% of the input) | 96.632 | 96.632 (ffmpeg) | 96.929 (mkvextract) | n/a |
| flac -> ogg (`.oga`), flac album (287.7 MB): throughput (MB/s of input) [cpu 8] | 648.3 | 810.4 (ffmpeg) | n/a | FAIL |
| flac -> ogg (`.oga`), flac album: peak memory (MB) | 5.2 | 68.5 (ffmpeg) | n/a | PASS |
| [extra] flac -> ogg, flac album: output size (% of the input) | 100.480 | 100.450 (ffmpeg) | n/a | n/a |
| ogg (`.oga`) -> flac, flac album (289.0 MB): throughput (MB/s of input) [cpu 8] | 969.1 | 1044.4 (ffmpeg) | n/a | FAIL |
| ogg (`.oga`) -> flac, flac album: peak memory (MB) | 5.3 | 68.0 (ffmpeg) | n/a | PASS |
| [extra] ogg -> flac, flac album: output size (% of the input) | 99.550 | 99.552 (ffmpeg) | n/a | n/a |
| ogg -> ogg (`.oga`), flac album (289.0 MB): throughput (MB/s of input) [cpu 8] | 798.7 | 1019.9 (ffmpeg) | 233.6 (ogg crate) | FAIL |
| ogg -> ogg (`.oga`), flac album: peak memory (MB) | 5.2 | 68.2 (ffmpeg) | 6.1 (ogg crate) | PASS |
| [extra] ogg -> ogg, flac album: output size (% of the input) | 100.030 | 100.000 (ffmpeg) | 100.000 (ogg crate) | n/a |

pinning: cpu 8 (bench_pin=core); runs a command: five alternated rounds
commit: 31db21e (plus the uncommitted bench files of this pair, which the binary under test does not include)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

Load average 7.5, 8.3, 12.3 before the run and 8.5, 7.5, 11.3 after.
The three FLAC rows fail as they did in the first run, by a fifth, a
fourteenth and a fifth.

### 2026-12-10, `feat/ebml-ogg-ts`, first run

| Target | Ours | Reference 1 | Reference 2 | Result |
|---|---|---|---|---|
| opus -> ogg, opus podcast (286.1 MB): throughput (MB/s of input) [cpu 8] | 649.1 | 103.7 (ffmpeg) | 263.4 (ogg crate) | PASS |
| opus -> ogg, opus podcast: peak memory (MB) | 5.2 | 68.0 (ffmpeg) | 6.0 (ogg crate) | PASS |
| [extra] opus -> ogg, opus podcast: output size (% of the input) | 100.000 | 100.000 (ffmpeg) | 100.000 (ogg crate) | n/a |
| opus -> opus, opus podcast (286.1 MB): throughput (MB/s of input) [cpu 8] | 656.2 | 101.9 (ffmpeg) | 264.7 (ogg crate) | PASS |
| opus -> opus, opus podcast: peak memory (MB) | 5.0 | 68.0 (ffmpeg) | 5.9 (ogg crate) | PASS |
| [extra] opus -> opus, opus podcast: output size (% of the input) | 100.000 | 100.000 (ffmpeg) | 100.000 (ogg crate) | n/a |
| ogg -> opus, opus podcast (286.1 MB): throughput (MB/s of input) [cpu 8] | 655.7 | 102.8 (ffmpeg) | 266.4 (ogg crate) | PASS |
| ogg -> opus, opus podcast: peak memory (MB) | 5.1 | 68.2 (ffmpeg) | 6.1 (ogg crate) | PASS |
| [extra] ogg -> opus, opus podcast: output size (% of the input) | 100.000 | 100.000 (ffmpeg) | 100.000 (ogg crate) | n/a |
| [extra] opus -> opus, opus podcast (286.1 MB), `--strip-metadata`: throughput (MB/s of input) [cpu 8] | 664.5 | 102.5 (ffmpeg -map_metadata -1) | n/a | n/a |
| [extra] opus -> opus, opus podcast, `--strip-metadata`: peak memory (MB) | 4.7 | 68.1 (ffmpeg -map_metadata -1) | n/a | n/a |
| [extra] opus -> opus, 600 s to 1200 s of the opus podcast (286.1 MB) (`--start 600 --end 1200`): throughput (MB/s of the whole input) [cpu 8] | 22071.5 | 2497.4 (ffmpeg -ss -to) | n/a | n/a |
| [extra] opus -> opus, 600 s to 1200 s of the opus podcast: peak memory (MB) | 4.9 | 68.3 (ffmpeg -ss -to) | n/a | n/a |
| opus -> mkv (`.mka`), opus podcast (286.1 MB): throughput (MB/s of input) [cpu 8] | 1124.5 | 100.5 (ffmpeg) | 189.0 (mkvmerge) | PASS |
| opus -> mkv (`.mka`), opus podcast: peak memory (MB) | 5.5 | 68.8 (ffmpeg) | 47.0 (mkvmerge) | PASS |
| [extra] opus -> mkv, opus podcast: output size (% of the input) | 103.463 | 103.485 (ffmpeg) | 101.050 (mkvmerge) | n/a |
| mkv (`.mka`) -> opus, opus podcast (296.0 MB): throughput (MB/s of input) [cpu 8] | 716.7 | 90.9 (ffmpeg) | 360.3 (mkvextract) | PASS |
| mkv (`.mka`) -> opus, opus podcast: peak memory (MB) | 5.3 | 68.5 (ffmpeg) | 30.2 (mkvextract) | PASS |
| [extra] mkv -> opus, opus podcast: output size (% of the input) | 96.632 | 96.632 (ffmpeg) | 96.929 (mkvextract) | n/a |
| flac -> ogg (`.oga`), flac album (287.7 MB): throughput (MB/s of input) [cpu 8] | 646.1 | 810.7 (ffmpeg) | n/a | FAIL |
| flac -> ogg (`.oga`), flac album: peak memory (MB) | 5.3 | 67.9 (ffmpeg) | n/a | PASS |
| [extra] flac -> ogg, flac album: output size (% of the input) | 100.480 | 100.450 (ffmpeg) | n/a | n/a |
| ogg (`.oga`) -> flac, flac album (289.0 MB): throughput (MB/s of input) [cpu 8] | 989.4 | 1217.7 (ffmpeg) | n/a | FAIL |
| ogg (`.oga`) -> flac, flac album: peak memory (MB) | 5.1 | 68.9 (ffmpeg) | n/a | PASS |
| [extra] ogg -> flac, flac album: output size (% of the input) | 99.550 | 99.552 (ffmpeg) | n/a | n/a |
| ogg -> ogg (`.oga`), flac album (289.0 MB): throughput (MB/s of input) [cpu 8] | 854.1 | 1099.1 (ffmpeg) | 277.2 (ogg crate) | FAIL |
| ogg -> ogg (`.oga`), flac album: peak memory (MB) | 5.0 | 68.1 (ffmpeg) | 5.9 (ogg crate) | PASS |
| [extra] ogg -> ogg, flac album: output size (% of the input) | 100.030 | 100.000 (ffmpeg) | 100.000 (ogg crate) | n/a |

pinning: cpu 8 (bench_pin=core); runs a command: five alternated rounds
commit: 31db21e (plus the uncommitted bench files of this pair, which the binary under test does not include)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

Load average 8.0, 12.0, 14.9 before the run and 5.8, 9.6, 13.6 after;
10 GB of memory available at the end. The run made the inputs first
(encoding ten hours of Opus), so the cache was freshly written.

## Conclusions

- **Opus, the per-packet shape, is ours by a wide margin and the
  margin repeats**: 650 to 660 MB/s (about 4.3 million packets a
  second), 2.5 times the `ogg` crate, which does less, and 6.2 times
  ffmpeg on one core. Into Matroska 1124 MB/s, 6 times mkvmerge; out
  of it 717 to 797, 2.0 to 2.4 times mkvextract.
- **FLAC through Ogg loses to ffmpeg in every direction, both runs**:
  0.80 of it into Ogg, 0.81 and 0.93 out of it, 0.78 through it. The
  packets here are frames of about 5 KiB, so the time is per byte, and
  per byte ours does more than a copy. The likely places, none
  profiled: a FLAC file's frames are found by parsing each next
  header and checking the CRC-16 of everything before it
  (`DOCS/formats/ogg.md`), which is a pass over every byte; every Ogg
  page read has its CRC-32 checked and every page written has one
  computed, a second and third pass. flac to ogg, with the frame
  search and one page checksum, is the slowest of the three (648);
  ogg to flac, with one page checksum and no search, the fastest
  (969 to 989). Whether ffmpeg checks page checksums on reading was
  not looked up. A faster CRC (slicing by 8 or 16 for both) is the
  first thing to try; this is the row to profile.
- **Memory is a page and a packet**: 4.7 to 5.5 MB for ten hours of
  sound, under the `ogg` crate's 5.6 to 6.1, against ffmpeg's 68 and
  MKVToolNix's 30 to 47.
- **Sizes.** Ogg to Ogg Opus comes out the size it went in to the
  third decimal of a percent, as do ffmpeg's and the crate's. FLAC
  into Ogg is 0.48% over the file (ffmpeg's 0.45%), and Ogg FLAC
  through ours 0.03% over what ffmpeg wrote: our pages hold a little
  less. Matroska costs Opus 3.5% (ours and ffmpeg's; a SimpleBlock
  header to a 160-byte packet); mkvmerge's is 1.05%, and where it
  saves the rest was not looked into.
- **The cut** takes 12 ms of wall clock for ours and 113 for ffmpeg
  (286.1 MB over the row's rates), and only ours is the samples asked
  for. Nothing seeks, so a cut near the end of this file would read
  ten hours to get there, about half a second at these rates; not
  measured.
- **Not justified by these numbers**: a claim about Vorbis, about
  files with pictures or several streams, or about ffmpeg given more
  than one core. Two runs, one machine under load, synthetic sound.
- Tech debt (`STATE.md`): the three FLAC rows that fail; a run with
  the `oggz` tools installed; a row that gives ffmpeg its threads.
