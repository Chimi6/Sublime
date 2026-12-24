# Matroska and WebM

EBML elements (RFC 8794) holding tracks of coded packets in clusters
(RFC 9559). WebM is the same syntax with the DocType `webm` and a short
list of codecs (VP8, VP9, AV1, Opus, Vorbis). `src/io/ebml` reads and
builds elements; `src/io/matroska` knows what they mean: `reader.rs`
demuxes into the streaming half of the media hub (`media::stream`,
`DOCS/formats/streaming.md`; `DOCS/formats/media.md` says how it meets
the shared model), `writer.rs` muxes out of it, `push.rs` is the muxer
a host pushes encoder output into (the browser's `createMuxer("webm")`
and `("mkv")`, its tracks from `media::webcodecs`).

## Status

- `mkv` and `webm` to each other, to `ogg`, `opus` and `flac` (the audio
  tracks those hold), and into themselves (a recording gets its index
  and length; with `--no-audio`, `--no-video`, `--no-subtitles`,
  `--audio-track`, `--strip-metadata`,
  `--start`, `--end`, a file is filtered or cut): shipped, streams
  copied bit for bit.
- From `ogg`, `opus`, `flac` and `ts` into `mkv` (and `webm` where the
  codec allows): shipped.
- From `mp3` and `aac` into `mkv`, their frames copied: shipped
  (`DOCS/formats/mp3.md`, "Copied into a container").
- The sound decoded, with both the audio and the media family: `mkv`
  and `webm` to `wav`, `aiff`, `flac` and `mp3` (an MP3 track into `mp3`
  is copied: `DOCS/formats/mp3.md`; `converters::decode`,
  through `audio::decode` as `decodeAudio` decodes it: the first audio
  track or `--audio-track`'s, of Vorbis, Opus, FLAC, AAC, ALAC, MP3 or
  uncompressed samples; video and other tracks dropped, a loss). A FLAC
  track into `flac` is copied as it is. Other codecs (AC-3) are refused
  with their name. `DOCS/formats/vorbis.md`,
  `DOCS/formats/opus.md`.
- `mkv` and `webm` into `mp4`, `mov` and `m4a`, and `mp4`, `mov`, `m4a`
  into `mkv` and `webm` (`3gp` into `mkv`): shipped, through
  `stream::bridge` (`DOCS/formats/media.md`). Into MP4 the reader is
  pulled as a `media::Demuxer`: video decode times are worked out from
  the order of the frames (Matroska stores only when a frame is shown),
  sound is put back on its sample grid, a `CodecDelay` becomes an edit,
  and a VP9 track's feature list becomes its `vpcC`. Text subtitles become
  timed text (`DOCS/formats/subtitles.md`). Vorbis, subtitles that are
  pictures, chapters and attachments but pictures do not go into MP4
  (reported); a cut
  into MP4 is refused. Checked against ffmpeg by hand: every Matroska
  and WebM fixture converted to MP4 decodes without a message and its
  streams hash as the source's (`ffmpeg -c copy -f streamhash`), and a
  1.04 GB H.264 and AAC file converts in 0.33 to 0.53 s and 10 MB
  (`ffmpeg -c copy`: 0.67 to 0.95 s, 74 MB).
- Benchmarks against ffmpeg, mkvmerge and the Rust crates:
  `DOCS/benchmarks/mkv-remux.md`.

Oracles (`tests/container_suite.rs`): every fixture in
`tests/fixtures/containers` (ffmpeg and mkvmerge output: VP8, VP9, AV1,
H.264 with B-frames, HEVC; Opus, Vorbis, FLAC, AAC, MP3, AC-3; SubRip;
chapters, an attachment, tags; live output with no sizes; laced blocks;
zlib-compressed frames) demuxes to the packets ffmpeg reads: count, the
MD5 of the bytes, key frames, and each time to the millisecond. Every
fixture then goes through every container that holds one of its codecs
and reads back the same. Cut short at every length and with bytes
flipped, none panics; `tests/fixtures/hostile/container-ebml-*` are the
lies told on purpose (`scripts/gen-container-hostile.py`).

## Reading

The file is read as a flat run of elements. Segment and Cluster are
passed through as headers, so "size not known" (what a browser's
MediaRecorder and `ffmpeg -live 1` write for both) needs no special
case: a cluster ends where the next element that is not a cluster's
begins. Every other master element (SeekHead, Info, Tracks, Tags,
Chapters, Attachments) is read whole, capped at `limits::EBML_HELD`
(64 MiB; attachments at 256 MiB), and parsed from memory with nesting
capped at `limits::EBML_NESTING`. Cues are passed over by the reader;
a seek in a decoded file and a file opened for its packets read them
on their own (`io::matroska::cues`). One block is held at a time
(capped at 256 MiB), in a buffer that is reused. At each cluster the
reader tells its sink where the cluster starts (`MediaSink::unit`), for
a sink that keeps an index (`media::scan`) to come back to it by
`jump`.

- **Colour.** The track's Colour element: the four H.273 code points,
  MaxCLL and MaxFALL, and MasteringMetadata (a number it leaves out is
  zero, "not known"; one that cannot be, a NaN or a chromaticity past 1,
  drops it whole). 2 is "not stated", as is the reserved zero of the
  transfer and the primaries; a matrix of zero is RGB. **Which wins**
  where the element and the stream's own headers disagree is one rule
  for this container and MP4 (`params::Colour::settle`): the
  container's word, field by field, and the stream's for each field the
  container leaves out; the mastering display and the light levels
  likewise. Chroma siting and the bit depths of the element are not read.
- **Projection.** A flat picture's roll of 90, 180 or 270 degrees is the
  track's rotation (Matroska counts it counterclockwise). Any other pose,
  and 360-degree video, is passed over. **DateUTC** is when the file was
  made (`Header::created`).
- **Dolby Vision's** configuration (a BlockAdditionMapping) is dropped
  and reported.
- **What comes after the clusters.** Writers put Tags, Chapters,
  Attachments or even Tracks at the end. When the input can be rewound,
  the seek index says where they are and they are read before the first
  packet goes out; from a pipe they arrive too late and are reported as
  a loss.
- **Blocks.** SimpleBlock and BlockGroup (Block, BlockDuration,
  ReferenceBlock: its absence makes a key frame; DiscardPadding).
  BlockAdditions (alpha, HDR10+) are dropped and reported.
- **Lacing.** Xiph, EBML and fixed: each frame becomes a packet, timed
  from the track's DefaultDuration, or by counting what Opus, Vorbis
  and FLAC packets decode to, or else all at the block's time.
- **Times.** A packet's time is its cluster's plus the block's 16-bit
  offset, in the Segment's TimestampScale, less the track's CodecDelay;
  the hub gets nanoseconds, so nothing is rounded on the way in.
- **Compression.** Header stripping (algorithm 3) and zlib (0, frames
  capped at 32 MiB inflated) are undone. An encrypted track, bzip2 or
  LZO is dropped and reported.
- **Tags.** SimpleTags aimed at the whole file become the hub's tags
  (`DATE_RELEASED` is the date, `PART_NUMBER` the track number); those
  aimed at a track stay with the track (and join the file's when the
  track is decoded into a sound file), except the statistics mkvmerge
  and ffmpeg compute (`BPS`, `DURATION`, `NUMBER_OF_FRAMES`, ...), which
  any change to the streams makes wrong. Tags aimed at chapters and
  attachments, and those holding bytes, are dropped and reported. Nested SimpleTags are flattened.
  Some tags describe the file and not what it holds: ffmpeg, writing a
  Matroska file from an MP4, records the MP4's `MAJOR_BRAND`,
  `MINOR_VERSION` and `COMPATIBLE_BRANDS` and its own name (`ENCODER`)
  as tags of the file, and each MP4 track's `HANDLER_NAME` and
  `VENDOR_ID` as tags of the track. They are read and, into Matroska or
  WebM, written back as they are; into any other family of container
  (MP4, MOV, M4A, Ogg, Opus, FLAC) they stay behind (`media::carried`),
  without a loss, since they would say of the new file what was true of
  the old. A track's `ENCODER` names the codec's encoder and does cross
  (into an Ogg stream's comments); into MP4, which has no place for a
  track's tags, it is reported lost by name.
- **Attachments.** Pictures (JPEG, PNG, GIF, BMP, WebP, by their media
  type and their first bytes) are cover art to every format but Matroska
  (`Header::pictures_as_tags`): MP3, WAV and AIFF hold them in an ID3
  tag, FLAC and Ogg in picture blocks, MP4 and M4A in `covr`, whether the
  sound is copied or decoded. One whose name starts with `cover` is the
  front cover; another keeps its file name as its description. MOV and
  WebM hold no picture, and no other format holds a font or any other
  attached file: each is reported, by name. Matroska to Matroska keeps
  them all as they are.
- **Chapters** are flattened to a list (start, end, first display
  string); editions, nested atoms' structure and flags are not kept.
- **Damage.** Bytes that are not an element are passed over to the next
  Cluster id, with a warning; a file cut inside a block ends there, with
  a warning, and so does one cut inside any other element once its
  first packet has been read (a cluster's time, the tags after the
  clusters). An element the seek head names past the clusters that the
  file ends inside is left out, with a warning.

## Writing

Front to back, one cluster in memory:

    EBML header | Segment (size "not known") | SeekHead + Void | Info
    | Tracks | Chapters | Attachments | Tags | Cluster ... | Cues

A cluster starts at every video key frame, and after 5 seconds or
5 MiB; blocks are SimpleBlocks, or BlockGroups where a duration
(subtitles) or DiscardPadding (the cut end of an Opus stream) must be
stated. Times are milliseconds. Cues hold every video key frame, or
every cluster when there is no video. Every
subtitle has an entry too, with its place in the cluster and its length
(`DOCS/formats/subtitles.md`). Nothing is laced.

Three things are known only at the end: the Segment's size, the
position of the Cues (an entry of the SeekHead, for which a Void is
kept), and the Duration (a Void in Info when the source states none).
They are offered as amendments (`Context::amend`): written over the
start of a file, a buffer or the module's output, and left as they are
for a pipe, where the file is what a live recording is: it plays, and
seeks less well.

A video track's Colour says what its source's container said (`colr`,
or the VP9 record of an MP4; Colour), with MaxCLL, MaxFALL and
MasteringMetadata, and nothing where nothing was stated: what only the
stream says stays in the stream. From MP4 an ICC profile and a Dolby
Vision configuration have no place here and are reported; into MOV,
whose `colr` has no range, a full range is (but for VP8 and VP9, whose
record has it). A rotation read is not
written, and is reported.

### Colour in players

Measured on 2026-12-22, headless, with eight flat patches (red, green,
blue, yellow, cyan, magenta, grey and a brown) coded as BT.709 in the
limited range at 640 by 360, the stream saying nothing of it, drawn from
a `<video>` to a canvas. The numbers are how far the patches' 24 RGB
values are from the right ones, the mean and the most, of 255; 2.6 and
12 are what the coding itself costs.

| WebM | without Colour | Colour says BT.709 | Colour says BT.601 |
|---|---|---|---|
| Chrome 158, VP8 | 6.4, 22 | 2.6, 12 | |
| Chrome 158, VP9 | 6.4, 22 | 2.6, 12 | 6.4, 22 |
| Firefox 162, VP8 | 6.4, 22 | 6.4, 22 | |
| Firefox 162, VP9 | 2.6, 12 | 2.6, 12 | 2.6, 12 |

Chrome takes the element, and without it guesses BT.601 at this size.
**Firefox passes over it** for both codecs: it shows VP8 as BT.601 and
VP9 of unknown colour as BT.709 here whatever the file says. So BT.709
in VP8 comes out off in Firefox, and nothing in the file helps it (VP8's
own header has no code for BT.709); VP9 is right in both.
## WebM

The writer refuses codecs outside VP8, VP9, AV1, Opus and Vorbis (the
filter drops such tracks first and reports each), and writes no
attachments (reported).

## The push muxer

`io::matroska::push::PushMuxer` takes tracks described as WebCodecs
describes them (`TrackConfig`: a codec string, size or rate and
channels, the decoder configuration's `description`) and chunks with
times in microseconds, and writes into a buffer the host drains
(`take`). Encoders run at different paces, so chunks wait in a queue per
track and are written in order of time once every track has one waiting,
or a track is two seconds or 8 MiB ahead. `finish` writes the last
cluster and the Cues and returns the amendments as positions and bytes.
An AV1 track given no `description` (browsers' encoders give none)
gets its `av1C` from the sequence header that starts its first key chunk
(`av1.rs`; the same four bytes ffmpeg writes for the same stream, by test). An
Opus track's chunks are stamped from zero by the encoder and include
its pre-skip: the track gets CodecDelay from its `OpusHead` and blocks
are written at the chunk's time. `wasm/README.md` has the host's side.

Any other codec's delay (`set_delay`) is a CodecDelay as well, and
`cut_end` makes an encoder's padding DiscardPadding on the last block;
each sound track's last two chunks are held back for it, since padding is
known only at the encoder's end. What players make of an AAC track that
has them, measured on 2026-12-22 with a click every second beside the
same file in MP4 (AAC from ffmpeg, 1,024 samples of delay at 48 kHz):

| | delay stated | not stated | the delay's packet left out |
|---|---|---|---|
| ffmpeg | exact | 1,024 samples late | in step, but the first 1,024 samples are spoilt (they overlap the packet left out) |
| Chrome 158, `<video>` | 0.3 ms late | 21.3 ms late | not tried |
| Chrome 158, `decodeAudioData` | 16 samples late (the block times' milliseconds) | 1,024 late | not tried |
| Firefox 162, `<video>` and `decodeAudioData` | 1,024 samples late | the same | not tried |

A delay of 5,000 samples behaves the same way: Chrome within 8 samples of
the MP4, Firefox late by all of it. So the delay is stated: never worse
than leaving it out, and right in all but Firefox, of which the browser's
muxer warns.

## Not done

- Seeking by Cues: a cut reads from the start and discards.
- Block additions, ContentEncodings other than the two above, track
  operations, 3D, writing a Projection or a DateUTC, chroma siting,
  Dolby Vision, editions and nested chapters.
- EBML Void space is not reserved for tags edited in place; CRC-32
  elements are neither checked nor written.
- Segment linking, several Segments (a second is read as more of the
  first).
