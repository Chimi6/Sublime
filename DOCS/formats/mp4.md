# MP4, MOV, M4A, 3GP

The ISO base media file format (ISO/IEC 14496-12) and QuickTime, the
format it was drawn from: a file is a tree of boxes, each a 32-bit size
and a four-character type. `moov` is the index (a `trak` per track, with
a sample table that says where every sample lies in the file and when it
plays); `mdat` is the samples; a fragmented file has a short `moov` and
then `moof`/`mdat` pairs, each `moof` indexing the samples after it.
Sublime reads all of these and writes MP4, MOV and M4A
(`src/io/isobmff`), and never decodes a sample: every conversion here is
a stream copy. The model it converts through is `DOCS/formats/media.md`.

## Status

- `mp4`, `mov`, `m4a`, `3gp` read; `mp4`, `mov`, `m4a` written; every
  pair between them, and each into itself. Shipped.
- `mp3` and `aac` files copied into `mp4`, `mov` and `m4a` (MP3 into `m4a`
  only when asked): `DOCS/formats/mp3.md`, "Copied into a container".
- The stream-copy options on all of them (below). Shipped.
- A push muxer in the library (`io::isobmff::mux::Mp4Writer`) and in the
  WebAssembly module (`createMuxer`), and a planned copy for files that
  stay outside the module (`remux`): `wasm/README.md`. Shipped.
- Benchmarks against `ffmpeg -c copy`, MP4Box and the `mp4` and
  `mp4parse` crates: `DOCS/benchmarks/mp4-remux.md`.
- The sound decoded, with both the audio and the media family: `mp4`,
  `mov` and `3gp` to `wav`, `aiff`, `flac` and `mp3` (an MP3 track into
  `mp3` is copied: `DOCS/formats/mp3.md`)
  (`converters::decode`, through `audio::decode` as `decodeAudio`
  decodes it: the first audio track or `--audio-track`'s, of AAC, ALAC,
  FLAC, MP3, Opus or uncompressed samples, the edit list applied; video
  and the other tracks dropped, a loss; a FLAC track into `flac` copied
  as it is). `m4a` keeps its own pairs (`converters::m4a`), which hand
  Opus and uncompressed samples to the same decoder.

Oracles: 23 fixtures written by ffmpeg (`scripts/gen-media-fixtures.sh`,
`tests/fixtures/mp4`: H.264, HEVC, AV1, VP9 video; AAC, Opus, MP3, AC-3,
FLAC, ALAC and uncompressed audio; index first and last, fragmented both
ways, QuickTime, 3GP, rotation, two audio tracks, subtitles, a track that
starts late, tags, cover art and location in each of the three places
files keep it). `tests/media_suite.rs` holds our demuxer to the packets
ffmpeg reads from each (a count and an MD5 a stream), copies every
fixture into every container in every layout and reads it back (bytes,
times, edit lists, codec configuration), runs each option, drives the
push muxer in all its layouts, and damages every fixture. By hand,
`scripts/media-check` copies every fixture into every container and
layout (207 files) and has ffmpeg decode each, compare its packets with
the source's (`-c copy -f streamhash`) and its decoded pictures and
sound; `scripts/media-check-wasm` does the same for what the module's
muxer writes. Hostile inputs: `scripts/gen-media-hostile.py`.

## On the command line

    sublime convert clip.mov clip.mp4                  # change the container
    sublime convert clip.mp4 sound.m4a                 # the audio alone
    sublime convert clip.mp4 silent.mp4 --no-audio     # mute
    sublime convert clip.mov clean.mp4 --strip-metadata
    sublime convert phone.mp4 upright.mp4 --rotate 90
    sublime convert long.mp4 part.mp4 --start 1:30 --end 2:45
    sublime convert clip.mp4 stream.mp4 --layout fragmented
    sublime convert film.mp4 french.m4a --audio-track 2

| Flag | Does |
|---|---|
| `--no-audio` | leaves the audio tracks out |
| `--no-video` | leaves the video tracks out (what writing `.m4a` does by itself) |
| `--no-subtitles` | leaves the subtitle tracks out; the text track that names the chapters stays |
| `--subtitles <file>` | puts a subtitle file (srt, vtt, ass) in as a timed-text track: `DOCS/formats/subtitles.md` |
| `--audio-track <n>` | keeps only the nth audio track, from 1 |
| `--drop-unsupported` | drops each video, audio or subtitle track the target cannot hold, with a loss; without it a copy with such a track is refused (exit code 1), naming each track and the containers that hold it: `DOCS/formats/media.md`, "A stream the target cannot hold" |
| `--strip-metadata` | leaves out tags, cover art, creation dates, track and handler names, timed-metadata tracks |
| `--rotate <90\|180\|270>` | turns the picture clockwise, on top of any turn it has; the track header's matrix changes and no frame is touched |
| `--start <time>`, `--end <time>` | keeps a stretch: seconds (`12.5`) or `[h:]m:s` (`1:30`) |
| `--layout <where>` | `faststart` (default: the index first), `end` (the index last), `fragmented` |

A file converts into its own format (`clip.mp4` to `cut.mp4`), with any
of the options or with none: with none the index is moved to the front.
A track left out, tags removed and a cut are reported as losses (exit
code 2), as a resize is for an image; a turn is not.

### A cut

Nothing is re-encoded, so the picture can start only at a key frame: the
cut starts at the key frame at or before `--start` (a warning says
where), and every other track is cut to match. What is kept is the
samples from there to the last one shown before `--end`; an edit list on
each track then says exactly what plays: audio starts at the picture's
start, not at its own frame boundary, and reordered frames past the end
are hidden. A lossy audio track also keeps the frame before the cut,
which the edit list skips: such frames overlap, and the first one heard
needs its neighbour to decode whole. Uncompressed audio is cut to the
frame. A player that ignores edit lists shows up to a frame more at each
end.

### The index first

A stream copy knows every sample's size before it writes anything, so
the index goes first at no cost: the new `moov` is built, then the
samples are copied behind it. There is no second pass and nothing is
written back, so it works into a pipe. (`ffmpeg -movflags +faststart`
writes the file and then rewrites it.)

## What is read

- `ftyp` (the brand decides QuickTime or ISO; a file with none is
  QuickTime), `moov`/`trak`/`mdia`/`minf`/`stbl` wherever `moov` lies,
  found by walking the top-level box headers: a file is never read
  through, and only the index is ever read (`media::Source`).
- Colour: `colr` (`nclx`, `nclc`), else the VP8 or VP9 record; `mdcv`
  or `SmDm`, `clli` or `CoLL`. What these state wins over the stream's
  own headers, field by field, and the stream's stand for what they
  leave out (code point 2, a range `nclc` cannot say): the same rule as
  Matroska's (`params::Colour::settle`).
- Sample entries: `avc1`/`avc3`, `hvc1`/`hev1` (and Dolby Vision's
  `dvh1`/`dvhe` as HEVC), `av01`, `vp09`, `vp08`; `mp4a` (AAC, and MP3
  by its object type), `.mp3`, `Opus`, `fLaC`, `alac`, `ac-3`, `ec-3`;
  QuickTime's uncompressed audio (`sowt`, `twos`, `in24`, `in32`,
  `fl32`, `fl64`, `lpcm`, `raw `) and ISO's (`ipcm`, `fpcm`); `tx3g`,
  `text`, `wvtt`. QuickTime's version 1 and 2 sound descriptions and
  its `wave` atom. Anything else is a track of an unknown codec, copied
  within the family.
- `stts`, `ctts` (both versions), `stss`, `stsc`, `stsz`, `stz2`,
  `stco`, `co64`; `elst` (both versions); `tkhd`'s matrix (rotation),
  flags, layer, volume and size; `mdhd`'s language; `hdlr`.
- Fragments: `mvex`/`trex`, `moof`/`traf`/`tfhd` (every base-offset
  rule), `tfdt`, `trun` (every flag). `sidx` and `mfra` are not needed
  and not read.
- Tags: iTunes' list (`udta/meta/ilst`, with `covr`, `trkn`, `disk`,
  free-form `----` items), QuickTime's text atoms in `udta` (`©nam`,
  `©xyz`, ...), QuickTime's keyed metadata (`moov/meta` with `keys`),
  and 3GPP's `loci`. Location, make, model and software are tags like
  any other (`LOCATION`, `MAKE`, `MODEL`, `SOFTWARE`).

An uncompressed audio track has millions of samples of a few bytes; it
is read chunk by chunk (pieces of at most 1 MiB), never sample by sample.

## What is written

- Sample tables in their run-length forms; `co64` and 64-bit `mdat`
  sizes when the file passes 4 GiB, version 1 headers when a duration
  passes 32 bits.
- Samples in the order the source holds them, each track's in its own
  order: a copy reads the source front to back, and neighbouring samples
  kept together are copied as one range.
- Video sample entries as the source had them (colour, pixel aspect and
  the rest ride along); for a source of another family, one made from
  the model, with the colour its container stated as `colr` (`nclx`;
  `nclc` in a MOV, which has no range) and in the record of VP8 and VP9,
  and `mdcv` and `clli` (`SmDm` and `CoLL` for VP8 and VP9); audio entries likewise between files of one
  family, and rebuilt between QuickTime and ISO, whose sound
  descriptions differ (AAC and ALAC get QuickTime's `wave` form in a
  MOV; uncompressed audio becomes `ipcm`/`fpcm` in an MP4).
- Tags as they were between files of one family (`udta` and `meta`
  copied whole); translated between QuickTime and ISO.
- Fragmented: `moov` with `mvex`, then `moof` (`tfhd` with
  default-base-is-moof, `tfdt`, one `trun` with every field) and `mdat`
  every two seconds, cut at video key frames. A track that starts late
  keeps its edit list; samples carry their real decode times.

## The push muxer

`Mp4Writer::new(tracks, options)` and then `write(track, time, data,
out)` a packet at a time (or `account(track, time, length, out)` when
the caller writes the bytes itself), `finish(out)` at the end. It holds
the index only: 4 bytes a sample plus 12 a chunk (a chunk is a run of
one track's packets, so with two tracks taking turns nearly every
packet starts one): a few megabytes an hour, whatever the bit rate. Three layouts (`Layout`):

- `End`: media first, index last. One pass; `finish` returns one patch,
  the media's length over the `mdat` header.
- `Reserve(bytes)`: room is left before the media, and `finish` returns
  the index as a patch into it. An index that outgrows the room goes at
  the end, with a warning.
- `Fragmented(milliseconds)`: nothing is ever written back.

A packet's duration is the gap to the next packet of its track; its own
stated duration matters for the last. Packets must come in decode order
(`dts` not going back); the muxer writes them as they come, so the caller
interleaves. Timestamps may start anywhere: the earliest track starts at
zero, a track that starts later gets a leading gap in its edit list, and
video whose first frame is shown after it is decoded gets the edit that
puts it at zero. `count_edits_in_samples` has the movie count in the
sound's rate (the least multiple of several), so that priming and padding
are cut to the sample; a fragmented file's edit list goes out before the
length is known, so there the padding comes off the last samples'
durations, which our own reader takes for it (ffmpeg plays an MP4's
padding in every layout).

B-frames and decode times below zero. A track's media starts at its
first decode time, however far below its first shown time that is, and
every composition offset stays positive (`ctts` version 0); the edit's
`media_time` is the earliest shown time less the first decode time (plus
any priming), and the edit lasts to the end of the frame shown last, not
the one decoded last. This is what ffmpeg writes (it plays the same in
Chrome, Firefox, Safari and QuickTime, which all honour `elst`); a
negative `ctts` version 1 with no edit is the alternative, and older
players mishandle it. A fragmented file says the same: each piece's
`tfdt` is its decode time on the track's own clock, put as late after
the movie's start as the track's first shown frame, with the edit in the
short index. Read back for a copy, `remux::settle_starts` turns the first
`tfdt` of each track into an edit list as a plain file has it: the delay
becomes a gap ahead of the edit, and an edit without a length (0: open, as
fragmented files have it) gets the media's. A file whose every track starts
late starts at its first. `derive_decode_times(track)` is for packets that come in
decode order with only their shown times (a browser's WebCodecs encoder
gives no `dts`): the shown times, sorted, become the decode times, moved
back by the least delay that leaves no frame decoded after it is shown.
For a fragmented file the delay is fixed by the first piece, and a later
piece that needs more gets negative offsets (`trun` version 1).

### Two streams in one track

A smart render copies whole groups of pictures from a source and encodes
only the pieces around its cuts, so one track holds two encoders'
streams. `Mp4Writer` writes both forms the standard has:

- `set_in_band(track)`: the sample entry is `avc3` or `hev1`, and the key
  frames bring their parameter sets (the browser's muxer puts them in,
  before every key frame of either stream, so a seek to any of them finds
  the right ones).
- `add_description(track, ...)` and `use_description(track, number)`: a
  sample entry for each stream, which `stsc` (a fragment's `tfhd`) names.
  A chunk, and a fragment, holds samples of one description.

`expect_reordering(track, frames)` has a fragmented file's first piece
leave room for a later stream that reorders more than it does: ffmpeg
shifts the picture against the sound when offsets go below zero.

A third form needs nothing of the muxer: one plain `avc1` description
that holds both streams' parameter sets, the re-encoded stream's under
other ids, its slices renamed to them (`joinDescriptions` and
`bitstream.renumberPps` in `wasm/sublime-media.js`, H.264 only). Only
`pic_parameter_set_id` changes in a slice, and the new id's Exp-Golomb
code is as long as the old one's or whole bytes longer or shorter: codes
of 1, 9 and 17 bits (ids 0; 15 to 30; 255), 3 and 11 (1 and 2; 31 to 62),
5 and 13 (3 to 6; 63 to 126), 7 and 15 (7 to 14; 127 to 254) stand for one
another. So the rest of the header is not parsed and CABAC's data keeps
its place in its bytes; emulation prevention is done again over the
slice, with the last 03 of a slice that ends in zero words. Ids stay below
57; an id with no free partner there is refused. The copied samples are
not touched.

What plays them, tried with `bench/pairs/smart-render` on 2026-12-21 and
22: a 10 s H.264 source (x264, High, CABAC, 4 references, B-frames, groups
of 60) cut from frame 39 to frame 231, frames 60 to 179 copied, the rest
encoded by x264 with other settings (CAVLC, one reference) and by
OpenH264.

| | `avc3` | one joined `avc1` | several `avc1` |
|---|---|---|---|
| ffmpeg, from the start | MP4, MOV, fragmented, Matroska: no error; 192 frames, the 120 copied ones bit-identical to the source's, one frame apart; the sound the source's to within 1 of 32768 | the same, in the same four | MP4 and MOV the same; fragmented **fails** (72 of 192 frames: `tfhd`'s description is not followed) |
| ffmpeg, after a seek | no error | no error | **fails** (decoding errors) |
| Chrome 158, `<video>` | plays through; 60 of 60 seeks right | the same | **stops at the first join** (decoding error) |
| Chrome 158, Media Source Extensions | the same | the same | plays, 60 of 60 seeks right |
| Chrome 158 and Firefox 162, `openDemuxer` into `VideoDecoder` | 192 of 192 frames | 192 of 192 frames | not opened by our reader |
| Firefox 162, `<video>` | plays through; seeks right (below) | plays through; seeks right (below) | **stops at the first join** (x264's edges) **or shows wrong frames** (OpenH264's) |
| GStreamer (`qtdemux`, `avdec_h264`) | 192 frames | not tried | 192 frames |

Quick seeks in Firefox 162 (headless, software codecs, the frame's number
read off the picture), LimeKit's measurement of 2026-12-22: 0 wrong frames
of 12,960 on a single `avc1` join, 0 of 12,960 on an `avc3` join, 0 of
8,160 on a control encoded whole, 0 of 6,480 on the source. On very busy
machines its picture has stopped following the seeks: in our runs on
`avc3` files, and in an earlier pass of LimeKit's on the control, which
has no join (17 of 480 seeks, 3 of 6 runs). So the stall is not tied to
joins or to a way of joining; it looks like Firefox under load, the cause
unknown. Both the single `avc1` and `avc3` play correctly in desktop
Firefox and Chrome.

The browser's muxer warns of several descriptions. HEVC joined from two
x265 encodes decodes bit-identically in ffmpeg as `hev1` and as several
descriptions; no browser here decodes HEVC, and `joinDescriptions` does
not take it. Not tried: Safari, QuickTime, phones, hardware
decoders, televisions.

### Chapters

`set_chapters` writes both forms (`io::isobmff::chapters`): Nero's `chpl`
in the movie's `udta` (times in 100 ns, at most 255), and QuickTime's text
track, turned off, which every other track refers to with `tref`/`chap`;
the titles are the last of the media. A first chapter after zero is an
empty edit of the text track. A fragmented file has `chpl` alone. ffprobe
reads both back.

## Limits and what is not done

- 16,777,216 samples a file (155 hours of video at 30 frames a second),
  256 tracks, an index of at most 512 MiB, 1,048,576 top-level boxes.
  A sample past the end of the file (a download cut short) ends its
  track there, with a warning.
- Encrypted tracks (`encv`, `enca`) are refused. A reference movie
  (media in another file) is refused. A track whose samples use more
  than one sample description is refused by the reader, though the push
  muxer writes such files.
- Between QuickTime and ISO: timed text (`tx3g`) is copied, other text
  rewritten as it, closed captions refused, chapters' text copied;
  timecode and timed-metadata tracks are left out (a loss); a codec with no description in the
  other family is refused (ProRes into MP4); QuickTime holds no cover
  art and no free-form tags.
- Boxes the reader does not model are left behind: top-level `uuid` and
  `meta` (XMP; said as a loss), `iods`, track `tapt`, `sidx`, `mfra`.
  Sample groups (`sgpd`, `sbgp`) and `sdtp` are copied when every sample
  of the track is kept and dropped by a cut.
- A cut keeps the first part of an edit list that has several.
- A source that is not interleaved stays that way: samples are not
  reordered across tracks.
- The fragmented writer writes no `sidx` or `mfra`, and one `trun` a
  track a fragment.
- No codec is decoded: nothing here changes a codec, a frame rate or a
  size. FLAC and ALAC in MP4 are copied; neither is unpacked into a
  `.flac` file or decoded to WAV yet.
- Matroska, WebM, Ogg and MPEG-TS are other modules' (`media.md`).
