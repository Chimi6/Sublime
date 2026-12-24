# The media model

`src/media` is the hub the containers convert through, as `src/audio` is
for samples and `src/image` for pixels: **tracks and packets**. A demuxer
describes what a file holds and hands out its packets; a muxer takes the
same description and the same packets. Nothing in it decodes. This page
is the contract between container modules (ISO BMFF in `src/io/isobmff`;
Matroska and WebM, Ogg, FLAC as packets and MPEG-TS through the
streaming half, `media::stream`, described at the end): read it before
writing a demuxer or a muxer, and change it here first when the model
has to grow.

## Why packets, and why these fields

Moving a stream between containers is copying its coded frames and
rewriting the index around them. So the model carries exactly what an
index needs and no more: which track a frame belongs to, when it is
decoded and shown, how long it lasts, whether decoding can start there,
and where its bytes are. Everything a codec needs to start (its
configuration record) travels once, on the track, in one agreed form per
codec, so that a container never has to parse another container's
structures.

Three decisions shape the rest:

- **A packet's bytes may be a range of the source file**
  (`Data::Range { offset, length }`), not a buffer. A demuxer of a
  seekable file never reads a sample; whoever writes the output copies
  ranges. This is what keeps a 1.5 GB remux in the memory of its index,
  and what lets a browser assemble the output from `Blob` slices without
  reading anything at all.
- **Timestamps are integers in the track's own timescale**
  (`Track::timescale` ticks a second), never floats or a common unit.
  MP4 timescales (48000, 90000, 12288) and Matroska's (a nanosecond
  scale, usually milliseconds) both fit, and a copy within one family is
  exact. Use `media::rescale` and `media::earlier` to cross timescales;
  both are exact or round to nearest, and never drift because every
  timestamp is converted from its own absolute value, not accumulated.
- **Codec configuration has one canonical form per codec**, chosen to be
  what Matroska's `CodecPrivate` and WebCodecs' `description` already
  are, so two of the three consumers pass it through untouched.

## The types

```rust
pub struct Media {
    pub timescale: u32,          // the presentation's clock; 1000 when a container has none
    pub duration: Option<u64>,   // in `timescale`
    pub tracks: Vec<Track>,
    pub metadata: audio::Metadata, // tags and cover art, the audio hub's model
}

pub struct Track {
    pub id: u32,                 // the container's number for the track: unique, never 0
    pub kind: TrackKind,         // Video | Audio | Subtitle | Other
    pub codec: Codec,
    pub config: Vec<u8>,         // the codec's configuration, in the form below
    pub timescale: u32,          // ticks a second of this track's packets
    pub duration: Option<u64>,   // in `timescale`
    pub language: String,        // ISO 639-2 ("eng") or BCP 47; "und" when unstated
    pub name: String,
    pub enabled: bool,
    pub video: Option<Video>,    // width, height, rotation (0/90/180/270 clockwise), colour, mastering, light
    pub audio: Option<Audio>,    // sample_rate, channels, bits (0 when unstated)
    pub edits: Vec<Edit>,        // the edit list; empty: the media plays from 0
    pub frame: Option<ConstantFrame>, // uncompressed audio: bytes and ticks of one frame
    pub native: Option<Native>,  // the source container's own description, verbatim
}

pub struct Packet {
    pub track: usize,            // index into Media::tracks (not the id)
    pub dts: i64,                // decode time, track timescale; never decreases on a track
    pub pts: i64,                // presentation time; differs from dts only with reordering
    pub duration: u32,
    pub keyframe: bool,          // decoding can start here
    pub data: Data,              // Range { offset, length } | Bytes(Vec<u8>)
}

pub trait Source   { fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> io::Result<()>; fn length(&self) -> u64; }
pub trait Demuxer  { fn media(&self) -> &Media; fn next_packet(&mut self) -> Result<Option<Packet>, MediaError>; }
pub trait PacketSink { fn packet(&mut self, packet: &Packet, data: &[u8]) -> Result<(), MediaError>; }
```

`MediaError` is `Malformed` (the file is not what it says), `Unsupported`
(sound, but not handled, or the target cannot hold it) or `Io`; it
converts into `ConvertError`.

### Rules a demuxer keeps

- `next_packet` returns packets **by decode time across tracks** (ties by
  file offset), each track's in decode order. A muxer may rely on it for
  interleaving.
- `dts` is the container's own decode timestamp where it has one (MP4).
  A container that stores only presentation times (Matroska) gives the
  best decode time it can: `dts = pts` for tracks without reordering,
  and for reordered video a monotonic `dts <= pts` (the usual way is the
  running minimum of later packets' `pts`, or `pts` minus the codec's
  reorder delay). The MP4 muxer refuses a `dts` that goes backwards.
- `duration` is the packet's own. Where the container does not state it
  (a Matroska `SimpleBlock`), give the gap to the next packet of the
  track, and the default duration for the last.
- `keyframe` is the container's sync flag. Audio packets of the usual
  codecs are all key frames.
- A track that does not start at zero says so with `edits` (below), not
  by offsetting timestamps; timestamps are the media's own.
- Read the index, not the media: a demuxer over a `Source` asks for the
  ranges its index lies in and nothing else. `Source::read_at` fails on a
  short read, so a truncated file is an error where it is touched.
- Every count from the file is bounded (`limits`), and every allocation
  is backed by bytes the file really has.

### Edits

`Edit { duration, media_time }`: `duration` in `Media::timescale`,
`media_time` in the track's timescale, `None` for a gap. A leading gap is
a track that starts late; a first `media_time` above zero skips what is
before it (an encoder's priming samples, or the composition offset of
reordered video, so that the first frame shown is at time zero). An empty
list means the media plays from its first timestamp. Matroska has no edit
lists: its demuxer leaves `edits` empty (a `CodecDelay` becomes one edit
whose `media_time` is the delay), and its muxer turns a leading gap into
a timestamp offset and a first `media_time` into `CodecDelay` for audio.

### Codec configurations

`Track::config` holds, for each `Codec`:

| Codec | Packets | `config` |
|---|---|---|
| `H264` | length-prefixed NAL units (not Annex B) | `AVCDecoderConfigurationRecord` (`avcC` payload) |
| `Hevc` | length-prefixed NAL units | `HEVCDecoderConfigurationRecord` (`hvcC` payload) |
| `Av1` | temporal units of sized OBUs | `AV1CodecConfigurationRecord` (`av1C` payload); `configs::av1_record` makes one from a key frame |
| `Vp9` | frames (superframes whole) | the 8 bytes of `vpcC` after its version and flags, or empty |
| `Vp8` | frames | empty |
| `Aac` | raw access units (no ADTS) | `AudioSpecificConfig` |
| `Opus` | Opus packets | `OpusHead`, magic included |
| `Flac` | FLAC frames | `fLaC` and the metadata blocks, STREAMINFO first |
| `Alac` | ALAC frames | the 24-byte `ALACSpecificConfig` |
| `Mp3` | MPEG audio frames | empty |
| `Ac3`, `Eac3` | sync frames | `dac3` / `dec3` payload, or empty |
| `Vorbis` | Vorbis packets | the three headers, Xiph-laced |
| `Pcm { bits, float, big_endian }` | whole frames, any number | empty; `Track::frame` gives a frame's size |
| `Text` | SubRip text, a cue a packet; in ISO BMFF a `tx3g` sample | empty |
| `WebVtt` | a cue: its identifier, settings and text, a line end between; in ISO BMFF a sample of cue boxes | the file header, or empty |
| `Unknown(id)` | as the source has them | as the source has it; `id` is `mp4:<fourcc>` or `mkv:<CodecID>` |

These are Matroska's `CodecPrivate` for `V_MPEG4/ISO/AVC`,
`V_MPEGH/ISO/HEVC`, `V_AV1`, `A_AAC`, `A_OPUS`, `A_FLAC`, `A_ALAC` and
`A_VORBIS`, and WebCodecs' `description` for the same codecs. Two differ
from Matroska and need a line each in its demuxer: `V_AV1`'s private data
is the `av1C` record already; `V_VP9` usually has none (leave `config`
empty: the MP4 muxer writes a default record).

An `Unknown` codec is carried to a container of the same family (through
`native`) and refused by any other with `Unsupported`, naming the codec.

**Text.** Subtitles are the one kind of track a copy rewrites, since no two
families hold them alike (`DOCS/formats/subtitles.md`). `Codec::dialect`
says what form of text a packet is, outside MP4; `io::subtitle::decode`
reads it into a cue. Out of MP4, `bridge::Drain` reads samples as cues
(`io::isobmff::text::SampleReader`) and hands each on as a packet; into
MP4, `Mp4Writer` takes cues, or such packets, and makes the samples
(`CueLane`); into WebM, the filter rewrites every packet as WebVTT; between
MP4 and QuickTime `tx3g` is copied, and what the other does not know is
rewritten before the copy is planned (`text::cross`, its samples in
`Movie::made`). `Track::default` and `Track::forced` are of subtitles;
`Track::chapters` marks the text track that names an MP4's chapters, which
is none. Subtitle files put in (`--subtitles`) join a stream's packets by
time (`converters::subtitles::WithText`, `WithCues`).

### `native`

`Native::SampleEntry(bytes)` (ISO BMFF) or `Native::TrackEntry(bytes)`
(Matroska): the track's description exactly as the source stored it. A
muxer of the **same family** may copy it, which is how
pixel aspect ratio, an ICC profile, bit rates and whatever else the model
does not name survive an MP4-to-MOV copy. A muxer of another family
ignores it and builds its description from `codec`, `config`, `video`
and `audio`; whatever only `native` held is then lost, and the converter
says so in its declared fidelity.

## Options every container honours

`media::options::CopyOptions` is the one struct of stream-copy options,
filled by the command line and the module alike, so a flag means the same
for every container:

| Flag | Field | Meaning |
|---|---|---|
| `--no-audio` | `no_audio` | leave the audio tracks out |
| `--no-video` | `no_video` | leave the video tracks out |
| `--no-subtitles` | `no_subtitles` | leave the subtitle tracks out; the text track that names an MP4's chapters is not one of them and stays, linked to the tracks kept |
| `--subtitles <file>` | `subtitles` | put a subtitle file in as a track, for a target that holds them; the command line alone |
| `--audio-track <n>` | `audio_track` | keep only the nth audio track, from 1 |
| `--strip-metadata` | `strip_metadata` | no tags, cover art, dates, names, timed-metadata tracks |
| `--rotate <90\|180\|270>` | `rotate` | turn the picture, on top of any turn it has (metadata only) |
| `--start`, `--end` | `start`, `end` | the stretch kept, in microseconds; the start moves back to a key frame |
| `--layout <faststart\|end\|fragmented>` | `layout` | where the index goes, for containers with the choice |
| `--drop-unsupported` | `drop_unsupported` | drop each track the target cannot hold, with a loss, where the copy is otherwise refused |

**A stream the target cannot hold.** A copy re-encodes nothing, so a
track either goes over as it is or does not go. A whole track that did
not go used to be one more loss line under `converted-with-loss`
(Matroska with H.264 into WebM gave a WebM of the sound alone; WebM with
Vorbis into MP4 a silent MP4). Now every pair refuses such a copy before
it writes anything, for every video, audio and subtitle track that was
asked for (not left out by `--no-video`, `--no-audio`,
`--no-subtitles` or `--audio-track`) and that the target cannot hold, and says so twice: the
converter's error is `ConvertError::Unsupported` with the words
(`StreamsUnsupported`'s `Display`: each track, the containers that hold
it, and the three ways on), and beside it goes
`Event::StreamsUnsupported` with the refusal as data: the target's id
and, for each track, its index among the source's tracks (from 0, as
`probe` lists them), kind, codec (`probe`'s name) and `holdable_in`, the
ids of the containers written here that hold it. The command line exits
1 and, with `--log-format json`, logs the event
(`"event":"streams_unsupported"`, `"code":"stream-unsupported"`); the
module's result has it as `error` (`wasm/README.md`, Errors).
`--drop-unsupported` turns the refusal into a loss a track ("track 2
(audio, vorbis) was dropped: mp4 does not hold it"). When that drops
everything there was to write, the copy fails with the same event and
the dropped tracks, flagged `nothing_left` (code `no-streams`, "nothing
is left to write: m4a cannot hold track 2 (...), dropped as
--drop-unsupported asks, ..."), from the filter, `start_writer` and
the MP4 family's `remux::prepare` (`MediaError::NothingLeft`) alike.

Two things are left out without being asked, with a loss each, because
the target is what it is: video and subtitle tracks from a target that
is sound alone (M4A, Opus, FLAC, and Ogg as written here), as writing
`.m4a` always left them out, and data tracks (timecode, timed metadata),
which no family describes as another does. One limit stays a loss: a
target that holds fewer tracks than the file has (an Opus file holds
one) keeps the first and reports the rest.

Where it is decided: `stream::filter::Filter::start` for every copy into
Matroska, WebM, Ogg, Opus and FLAC (`converters::media` asks it ahead of
a copy out of MP4, with the tracks that have no form in the stream
model); `converters::container::write_from` for every copy into MP4, MOV
and M4A from another family; `isobmff::remux::prepare` for the copies
within that family (`MediaError::Unheld`, made into the refusal by
`converters::container`, which the module's planned copy reports the
same way). `converters::media::holdable_in` answers what holds a track.

Each is a `format::Setting`, listed in the read or write options of the
formats that honour it (`formats.rs`), so `sublime formats`, `sublime
check`, the docs and the module's `formats()` all show it, and a flag a
conversion does not use is warned of.

## WebCodecs

`media::webcodecs::track(&DecoderConfig, timescale)` makes a `Track` from
the fields of a `VideoDecoderConfig` or `AudioDecoderConfig` (`codec`
string, `description`, coded size or sample rate and channels), and
`webcodecs::ticks` converts a chunk's microseconds. An encoder's chunks
are then packets as they are. `media::configs` makes the records an
encoder leaves out: AV1's from the first key frame, VP9's from the codec
string, AAC-LC's from the rate and channel count.

## The index for a player: `media::index` and `media::params`

A copy needs only where packets lie; a page that decodes with WebCodecs
and cuts needs more of a track and of each sample, and `media::index`
is where that is modelled, beside the packet model and apart from it:

- `TrackInfo` (with `VideoInfo`, `AudioInfo`, `EditInfo`): a track as a
  decoder is configured and an editor lays it out. The RFC 6381 codec
  string, the picture's sizes, pixel shape, turn and flip, exact frame
  rate, profile, level, bit depth, chroma, colour as H.273 code points,
  high dynamic range (mastering display, light levels, Dolby Vision's
  record), whether pictures are reordered and whether groups are
  closed; the sound's rate, channels, encoder delay and padding; and
  where the track starts on the movie's clock.
- `SampleIndex`: a track's samples as columns (offset, size, decode
  time, presentation offset, duration, flags), with the edit list's
  start, the presented length and the reorder depth. The flags are
  `SYNC`, `OPEN`, `LEADING`, `DISPOSABLE` and `DAMAGED`; `Level` says
  how far they were checked (`Container`, `Keys`, `All`).
- `leading_by_time` and `reorder_depth`: what the times alone prove.

`media::params` reads what a stream says of itself, and nothing in it
decodes a picture: H.264's sequence parameter set (`h264`), HEVC's
configuration record and sequence parameter set (`hevc`), AV1's record
and sequence header (`av1`), VP9's record and frame header (`vp9`),
AAC's setup (`aac`), each into a `Stream`; and `classify`, the kind of
the picture in a sample from its first bytes, read through `SampleBytes`
a few bytes at a time so that a sample of megabytes costs hundreds of
bytes. (HEIC's HEVC decoder in `io::hevc` has a parameter set reader of
its own, which belongs to the `heic` family and reads everything a
decoder needs; this one is in `media` and reads what a player asks.)

A container module fills these from its own structures.
`io::isobmff::index::Indexed` does for MP4, MOV, M4A and 3GP: `open`
(the movie from `demux::read`, described; flags from `stss`, `sdtp`,
fragment flags, the `rap ` and `sync` sample groups and `stps`, then
from the times), `refine` (one sample's start, for a high dynamic range
stream whose mastering display is stated nowhere else), `index`,
`ranges`, and `verify` (the samples' first bytes read through a
`Source`; a read the source cannot serve yet leaves the work where it
is, so the browser's module feeds what `ahead` asks for and calls
again). `wasm/README.md` ("Packets for WebCodecs") has what a page sees
and what each level of flags costs; `tests/demux_suite.rs` holds every
sample of the fixtures to ffprobe's packets and to the picture kinds in
ffmpeg's trace of their headers (`scripts/gen-demux-fixtures.sh`,
`scripts/demux-expected.py`).

Matroska, WebM and MPEG-TS keep no index of their samples, and
`media::scan::Scanned` makes one by reading the file through with the
reader a conversion uses (`io::matroska`, `io::mpegts`), whose packets
go to a sink that keeps each one's place, size, times and kind (read
from the packet as it passes, so the flags are `Level::All`) and lets
the bytes go. What it adds to the stream model for that is small:
`MediaSink::unit`, by which a reader that can `Steps::jump` says where
the unit starts that the packets now coming begin in (a Matroska
cluster; the transport packet a PES packet starts in, and for an audio
frame cut across two PES packets the earlier one), and
`io::matroska::cues`, the Cues' points, which the audio decoder's seek
reads too.

- `open` steps the reader to the file's header and reads a Matroska
  file's Cues where the seek head names them; `scan(until)` reads on, to
  a sample count of one track or to the end; `index`, `ranges`, `tracks`
  and `facts` say what is known so far, whole once `complete()`.
- A packet that is a run of the file (`Packet::origin`: a Matroska
  frame stored plainly, laced or not) is given as that range. The others
  are read again (`fetch`): the reader jumps to the unit the packet
  begins in, the packets of the track before it in that unit are passed
  over, and those handed out are held to the index's size and time. The
  pass's own reader does this once the pass has ended, a second one
  before. `fetch_from` reads from the cluster a cue names, by time, for a
  file whose index is not whole.
- The file is a `Window` fed by the host (`Step::Need`), as the stream
  copies read: the index and a slice of the file are all that is held.
  The Cues are read through a window of their own.
- **What the containers do not state** is derived and said so in
  `wasm/README.md` ("Files without an index"), never guessed in silence:
  Matroska's decode times (`decode_times`: the presentation times in
  rising order, each sample given the one `reorder_depth` places before
  its own), the durations of blocks that state none (the gap to the next
  sample shown), a transport stream's picture durations (the gap to the
  next decode time), and VP9's description in WebM (its first key
  frame's header, `params::vp9::describe_key`). Times are the file's own
  ticks: Matroska's `TimestampScale` (the codec delay is `start_ticks`,
  not taken off every time as the stream reader's packets have it), a
  transport stream's 90 kHz from the earliest stream's first time.
- A Matroska file that ends inside an element, after its first packet,
  is one cut short: the reader stops with a warning where it used to
  fail, for a conversion as for the index.

`tests/demux_stream_suite.rs` holds every packet of eleven files from
ffmpeg and mkvmerge to ffprobe's times and sizes, to the bytes ffmpeg
copies out of the stream, and to the picture kinds in its trace
(`scripts/gen-demux-stream-fixtures.sh`).
An encoder's timestamps are when each chunk is shown, on one clock for
every track, so the MP4 muxer is told so (`Mp4Writer::set_shown_times`):
a track whose first chunk is shown after the first track's waits for it
in an empty edit, and its reordering (decode times before the shown
ones, `dts`) is cut by the media edit's start. Packets from a demuxer
keep the older rule (late by the first decode time), since a demuxer's
first decode time is where its track starts. What else an encoder states
goes to the muxer beside the track: its delay and padding
(`set_priming`, `set_padding`: the edit list starts after the one and
ends before the other), AAC's `roll` group of -1 (`set_roll`), and a
video track's `colr`, `pasp` and a `btrt` measured at the end
(`set_entry_boxes`). A fast-start file (`Layout::Reserve`) goes back
once: the index, the `free` box over the rest of the room and the
media's length in one patch; an index too large for the room goes last
and `Finished::index_last` says so.

The AAC encoder as a stream of packets (`aacenc::PacketEncoder`): planar
samples in, raw access units out as each is made, the ADTS stream's
units for the same samples however they are cut. It holds at most a few
frames of samples. The stream starts with 1024 samples of the encoder's
own (`PRIMING`) and ends with silence to a whole frame (the padding
`finish` returns).

## What a container module owes

1. A demuxer over `Source` implementing `Demuxer`, with its index bounded
   by `limits` and hostile fixtures in `tests/fixtures/hostile`.
2. A muxer taking `Vec<Track>` and packets (`PacketSink`), refusing at
   construction any codec it cannot describe.
3. Its formats in `formats.rs` with the `CopyOptions` settings it
   honours, and pairs to every other container in
   `src/converters/container.rs` (one table; a pair is a demuxer and a
   muxer). Between families the pair goes through `Demuxer` and
   `PacketSink`; within a family it may do better (ISO BMFF plans a copy
   by ranges, `io::isobmff::remux`). For a pair that ends in MP4, MOV or
   M4A, `container::write_from(demuxer, source, brand, name, output,
   context)` is the whole of it: it picks the tracks the options ask
   for, pumps the packets through `Mp4Writer`, reports what it left out,
   and asks for the one patch a file written in one pass needs
   (`Context::amend`). It refuses a cut, which needs an index before the
   first packet; a demuxer that has one can cut before it hands packets
   over. An audio track whose edit list skips media at its start (a
   Matroska `CodecDelay`) has that said again in the file written
   (`Mp4Writer::set_priming`); a video track's edit is made from its
   packets' times.
4. Fixtures written by another tool, with the packet hashes that tool
   reads (`scripts/gen-media-fixtures.sh`, `tests/media_suite.rs`), and a
   check against ffmpeg (`scripts/media-check`).

## The streaming half: `media::stream`

`src/media/stream` is a second, older set of types inside `src/media`,
and the Matroska, WebM, Ogg, FLAC-packet and MPEG-TS code is written
against it, not against the types above. It is here because those
containers were written on another branch at the same time as ISO BMFF,
and it stays for what it does that the pull model above does not:

- **Single-pass input.** Its demuxers read a file once, front to back,
  from an `audio::Source` that may be a pipe: `sublime convert - out.mkv`
  works, and so does a `MediaRecorder` file whose Segment and Clusters
  state no size and that has no index at all.
- **Constant memory without an index.** Nothing is known ahead of the
  packets, so nothing is held for them: a demuxer hands each packet to
  a sink as it meets it (`MediaSink`: `start(&Header)`, `packet`,
  `finish`, `done`, `notes`), borrowed from one buffer that is reused. A
  gigabyte moves in about 10 MB.
- **A filter that cuts without an index** (`stream::filter::Filter`):
  the options of `CopyOptions` carried out on packets as they pass, the
  cut found by holding one group of pictures.

Its types, in short (`DOCS/formats/streaming.md` has them in full, with
the filter's rules): `Header` (tracks, the audio hub's `Metadata`,
chapters, attachments, a duration in nanoseconds), `Track` (kind,
`Codec`, `private`, `timescale`, language, name, picture or sound,
`default_duration`, `codec_delay` and `seek_preroll` in nanoseconds,
`default`, `forced`, tags of its own), `Packet<'a>` (track, `pts`, an
optional `dts`, an optional `duration`, `keyframe`, `discard_end`,
borrowed `data`). Packet times are presentation times; a track with a
codec delay has its first packet before zero.

### How the two meet: `stream::bridge`

| | Shared model (above) | Streaming half |
|---|---|---|
| A file's shape | `Media` | `Header` |
| A track | `Track` (`config`, `edits`, `native`) | `Track` (`private`, `codec_delay`) |
| A packet | `Packet` (owned or a range; `dts` and `duration` always) | `Packet<'a>` (borrowed; `dts` and `duration` optional) |
| Reading | `Demuxer::next_packet` (pull, by decode time) | `Steps::step` into a `MediaSink` (push, in file order) |
| Options | `CopyOptions` | `filter::MediaOptions`, made from `CopyOptions` |

- **Descriptions** convert both ways (`shared_media`, `stream_header`,
  `stream_track`). Codecs map one to one where both name them (VP8, VP9,
  AV1, H.264, HEVC, Opus, Vorbis, FLAC, AAC, MP3, AC-3, E-AC-3, ALAC,
  SubRip as `Text`, WebVTT); the rest go by `mkv:<CodecID>`. `config` is
  `private` unchanged for every codec but VP9, whose Matroska
  CodecPrivate is a list of features (profile, level, bit depth, chroma)
  and becomes the eight-byte record and back. A codec delay becomes one
  edit whose `media_time` is the delay, with every time moved on by it;
  on the way back a leading gap becomes a time offset, the first
  `media_time` a `CodecDelay` for audio (for Opus the pre-skip of its
  `OpusHead`, rewritten to match) and a shift for video, and an edit
  list of more pieces is flattened and reported. Chapters, attachments,
  tags of single tracks and display size have no place in
  `Media`; rotation, data tracks and whatever only `native`
  held have none in `Header`: each is reported as a loss by the pair
  that crosses. Not a loss, and not carried either way between the two
  models: the tags that describe the source file itself
  (`media::carried`: an MP4's brands as ffmpeg records them in Matroska,
  the name of the program that wrote the file, a track's handler name).
- **`Pull`** makes a stream demuxer a `Demuxer`. Each reader
  (`MatroskaReader`, `OggReader`, `FlacPacketReader`, `MpegTsReader`)
  implements `Steps`: one element, page, frame or transport packet a
  step. `Pull` steps it into per-track queues until a packet can go
  out, and gives the rules above their due:
  - *By decode time across tracks*: the earliest of the tracks' next
    packets (`media::earlier`, ties by arrival), once every track has
    one in hand. Tracks are interleaved in the file, so that is a few
    packets away; when a track has none for longer (sparse subtitles, a
    stream that ended), the look-ahead stops at 1024 packets or 64 MiB
    and the earliest in hand goes out. Beyond that bound the order
    across tracks is the file's; within a track it is always exact.
  - *A monotonic `dts`*: the source's where it has one (MPEG-TS; a PES
    packet without one is decoded when it is shown). For Matroska video
    that may be reordered (H.264, HEVC, MPEG-2 and what the model has no
    name for; VP8, VP9 and AV1 are stored in presentation order) it is
    the presentation times in ascending order, a fixed number of frames
    late: the depth is measured on the track's first 64 packets (how far
    a packet comes before its turn to be shown, the last 16 left out as
    not yet certain), and the first packets' decode times step back from
    the first presentation time by a frame each. A frame reordered
    further than those 64 showed is decoded when it is shown. The whole
    track is then moved on by depth times a frame, and an edit skips
    that much, so the first picture is shown at zero: the way an MP4
    file states reordering, and what `write_from` expects.
  - *A real `duration`*: the packet's own (counted from the packet for
    Opus, Vorbis and FLAC; the track's default; the block's), less what
    is discarded at the end; otherwise the gap to the track's next
    decode time, for which one packet a track is held back, and the
    default duration or the last gap for the last.
  - *Timescales*: a track counted in a rate keeps it (Ogg, FLAC,
    MPEG-TS). Matroska counts in nanoseconds rounded to its millisecond:
    sound is given its sample rate (48 kHz for Opus) and put back on its
    sample grid while the stated times stay within two milliseconds of
    it, so the MP4 written has exact sample durations; pictures are
    given 90 kHz and keep their rounded times.
  - *AV1*: a track without its `av1C` gets one from its first key frame
    (`configs::av1_record`), waited for when the demuxer is opened.
  Memory is the look-ahead and the 64-packet window, not the file.
- **`drain`** moves any `Demuxer` into a `MediaSink` (reading ranges
  from the `Source`), which in the converters is the filter and behind
  it a stream muxer: MP4 into Matroska, WebM, Ogg, Opus and FLAC.

`src/converters/media.rs` holds the pairs of this half, and the ones
that cross: `IntoIso` (`Pull` into `container::write_from`, with the
tracks MP4 cannot describe dropped first) and `FromIso` (`Mp4Demuxer`
drained into the filter). The browser's push muxer for WebM and
Matroska takes its tracks from `media::webcodecs` and converts them
with `stream_track`.

### What still uses the stream types, and what folding them away takes

Still on `media::stream`: `src/io/ebml` (no model types), all of
`src/io/matroska` (reader, writer, `push.rs`), `src/io/ogg`,
`src/io/flac/stream.rs`, `src/io/mpegts`, `media/stream/filter.rs`, and
`src/converters/media.rs`. Nothing in `src/io/isobmff` or
`src/converters/container.rs` knows them.

This is debt: two `Track`s, two `Packet`s, two `Codec` enums and two
ways to read inside one hub, with a bridge that has to be right in both
directions. Folding the stream types away would take, in order of cost:

1. One `Codec` (the shared enum with the stream's extra names: MPEG-2
   and MPEG-4 video, Theora, MP2, ASS), and the Matroska CodecID table
   moved beside it. Mechanical.
2. The muxers (`MatroskaWriter`, `OggWriter`, `FlacStreamWriter`) taking
   `Vec<media::Track>` and `PacketSink`, with `codec_delay` read from
   `edits`. Chapters and attachments need a place in `Media` first, or
   Matroska-to-Matroska loses them.
3. The filter over `media::Packet`, or its cut moved behind `Demuxer`
   (a demuxer adapter that cuts), which would also give `write_from`
   the cut it refuses today.
4. The demuxers handing out `media::Packet` directly. This is the hard
   one: `Demuxer` is a pull over a random-access `Source`, and these
   demuxers are pushes over a stream. Either `Demuxer` grows a
   streaming form (no `Source`, packets with their bytes), which is
   what `Pull` already is from the outside, and the readers lose their
   borrowed-packet fast path into a sink; or the push trait is kept as
   a second, documented way to read. Until then a remux within this
   half (`mkv` to `webm`) does not go through `Pull`: it would cost a
   copy a packet and the look-ahead for nothing.

`sublime.remux` in the browser for these containers was the fifth item
here and is done without folding anything away: see the next section.

### A copy read in slices: `stream::slices` and `converters::sliced`

A browser cannot hand the module a gigabyte, and these containers have
no index to plan a copy from as MP4 has (Matroska's Cues are optional
and a recording has none; Ogg and MPEG-TS have none at all). So the
file is read through once, by the same demuxer, filter and muxer a
conversion runs, with two things changed under them
(`src/media/stream/slices.rs`):

- **The source is a `Window`**: the slices of the file the host has fed
  and nothing else, behind `audio::Source` (`Front`, a `Seekable`). A
  read whose bytes are not there fails with `WouldBlock` and notes the
  range wanted (at least a slice: 4 MiB in the module); a read is given
  whole or not at all, so a loop that fills a buffer loses nothing.
  The host feeds the range and the demuxer's step is taken again
  (`stream::awaits` tells such an error from a real one). Each reader
  keeps its source for that (`MatroskaReader::owning`,
  `OggReader::owning`, `MpegTsReader::owning`, over `Source::owned`),
  and each step can be taken again: an Ogg page and a transport
  stream's window are looked at whole before anything is passed, and
  the Matroska reader, which reads an element's header and then its
  body, goes back to where the step began (every element's bytes are
  read before anything is made of them; what a step notes twice is
  noted once). The FLAC file reader (`FlacPacketReader::owning`) reads
  its description over from the start, and a frame goes on from what
  was read of it (the bytes read stay in its own window). The window
  drops what the reader has passed, keeping what the step now waiting
  asked for wherever it lies (a Matroska file's tags at its end, read
  from the first cluster), so it holds a slice or two; one step may ask
  for `limits::SLICE_WINDOW` (320 MiB: one packet of the largest size
  allowed) and no more.
- **The output is a `Recorder`**: the bytes the muxer makes, and for a
  frame that is a run of the source only its range (`Piece::Bytes`,
  `Piece::Copy`), handed over as they are made. A stream packet says
  where it lies in the file when it lies there whole (`Packet::origin`:
  a Matroska frame stored plainly, each frame of a laced block its
  own, a FLAC file's frame, an MP4 sample; never an Ogg packet, which may lie across pages, nor a transport
  stream's access unit, which is put together and, for video,
  rewritten). The filter and `Pull` carry it along. A muxer that
  writes such a frame says so first (`slices::Claim`: the next write is
  the source at this offset), which is all that changes in it:
  `MatroskaMuxer::plan` notes the frames of a cluster and announces
  each as the cluster is written; into MP4, `Pull::ranges` hands the
  frame out as `Data::Range` without keeping its bytes and the copy
  counts it (`Mp4Writer::account`) and records the range. A range
  stands for bytes the same code would have written, so the pieces put
  together are the conversion's bytes: `tests/sliced_suite.rs` holds
  every fixture, container and option to that, with every read made to
  wait once and on files long enough for a wait to fall inside any
  element, page or packet.

`converters::sliced::Sliced` is the copy: `open(from, to, options,
length, settings)` for a pair of `converters::media` (out of Matroska,
WebM, Ogg, Opus, MPEG-TS or FLAC, and out of MP4, MOV, M4A or 3GP
into those, and of an MP3 or ADTS file into MP4, MOV, M4A or Matroska,
which `converters::sound_copy` reads itself, twice; only the pair the registry plans for the two formats, so
M4A into FLAC, the audio pair's with the audio family, is not one;
`MediaPair` is run as `stream::run` a step at a time, `IntoIso` as
`Pull` into `Mp4Writer` a packet at a time, `FromIso` as `bridge::Drain`
a packet at a time,
with `container::start_writer`, which is `write_from`'s own first half,
and the filter set up as `write_through` sets it up, so a copy the
conversion refuses for a stream the target cannot hold is refused here
with the same `StreamsUnsupported`), then `advance()` until `Done`: `Need`
(feed this range), `More` (take the pieces made). `Settings::keep`
false is a pass that only measures (the size, the losses, what to
write over the start), for a host that will write the file in a second
pass; `Settings::least` is the least bytes of a frame planned as a
range. Memory is the window, the pieces not yet taken (4 MiB), and
what the muxer keeps for its index, none of which grows with the
media's bytes. The module's `file_stream` (`wasm/src/media.rs`,
`wasm/README.md`) is this behind the calls `remux` already made
(`file_begin`, `file_feed`, `file_end`).

Out of MP4, MOV, M4A and 3GP (`FromIso`) the index is read first:
`Mp4Demuxer::open` over the window read anywhere (`slices::Reach`, a
`media::Source`), taken again from the start until every box it read
was there (the index may be at the end; what is fed for it is held
until it is whole, asked for 64 KB at a time). Then `bridge::Drain`,
`drain` a packet at a time: a sample whose bytes are not in waits, and
the same sample is taken again. The samples of a file need not be
stored in the order they are copied (a file that is not interleaved
keeps its sound after its pictures), so before each wait the window is
told where each track's next sample lies (`Window::mark`) and keeps the
slices that hold them. Into Matroska or WebM a sample of at least
`least` bytes, or any sample in a pass that only measures, is handed
on without its bytes (`Drain::blind`): the muxer names it as a range or
only counts it and writes none of what it was given. Opus samples are
always read (their length in samples is read from them), and so is
every sample into Ogg and FLAC, whose muxers read what they write.

Not done this way: MP4, MOV, M4A and 3GP among themselves (planned by
the index, `io::isobmff::remux`), and M4A into FLAC with the audio
family (the audio pair, which decodes).
