# The media model

`src/media` is the hub the containers convert through, as `src/audio` is
for samples and `src/image` for pixels: **tracks and packets**. A demuxer
describes what a file holds and hands out its packets; a muxer takes the
same description and the same packets. Nothing in it decodes. This page
is the contract between container modules (ISO BMFF in `src/io/isobmff`,
and Matroska/WebM, Ogg and MPEG-TS to come): read it before writing a
demuxer or a muxer, and change it here first when the model has to grow.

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
    pub video: Option<Video>,    // width, height, rotation (0/90/180/270 clockwise)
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
| `Text` | UTF-8 (a 16-bit length first in ISO BMFF) | empty |
| `WebVtt` | cues | the file header, or empty |
| `Unknown(id)` | as the source has them | as the source has it; `id` is `mp4:<fourcc>` or `mkv:<CodecID>` |

These are Matroska's `CodecPrivate` for `V_MPEG4/ISO/AVC`,
`V_MPEGH/ISO/HEVC`, `V_AV1`, `A_AAC`, `A_OPUS`, `A_FLAC`, `A_ALAC` and
`A_VORBIS`, and WebCodecs' `description` for the same codecs. Two differ
from Matroska and need a line each in its demuxer: `V_AV1`'s private data
is the `av1C` record already; `V_VP9` usually has none (leave `config`
empty: the MP4 muxer writes a default record).

An `Unknown` codec is carried to a container of the same family (through
`native`) and refused by any other with `Unsupported`, naming the codec.

### `native`

`Native::SampleEntry(bytes)` (ISO BMFF) or `Native::TrackEntry(bytes)`
(Matroska): the track's description exactly as the source stored it. A
muxer of the **same family** may copy it, which is how colour
information, pixel aspect ratio, bit rates and whatever else the model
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
| `--audio-track <n>` | `audio_track` | keep only the nth audio track, from 1 |
| `--strip-metadata` | `strip_metadata` | no tags, cover art, dates, names, timed-metadata tracks |
| `--rotate <90\|180\|270>` | `rotate` | turn the picture, on top of any turn it has (metadata only) |
| `--start`, `--end` | `start`, `end` | the stretch kept, in microseconds; the start moves back to a key frame |
| `--layout <faststart\|end\|fragmented>` | `layout` | where the index goes, for containers with the choice |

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
   over.
4. Fixtures written by another tool, with the packet hashes that tool
   reads (`scripts/gen-media-fixtures.sh`, `tests/media_suite.rs`), and a
   check against ffmpeg (`scripts/media-check`).
