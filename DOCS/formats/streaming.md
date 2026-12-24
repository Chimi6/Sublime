# The streaming media hub (`src/media/stream`)

Matroska and WebM, Ogg, FLAC as packets and MPEG-TS do not convert
through samples: they move coded packets from one wrapper to another
without decoding. `src/media/stream` is the model those four are written
against: a push model, read in one pass, in the memory of a few packets.

It is the second of two models inside `src/media`. The first, and the
one every container converts through, is in `DOCS/formats/media.md`
(`Media`, `Track`, `Packet`, the pull trait `Demuxer`): read that first.
Its last section says why this half exists, how the two meet
(`stream::bridge`), and what folding this one away would take. This
page is the detail of this half: its types, its codec table, and the
rules of its filter.

## Model

- `Header`: `tracks`, `metadata` (the audio hub's `Metadata`: tags by
  `TagKey`, pictures), `chapters` (start, end, title, language),
  `attachments` (name, MIME type, description, bytes), `duration`
  (nanoseconds, when the source states one).
- `Track`: `id` (the number in the source), `kind` (video, audio,
  subtitle, other), `codec`, `private` (the codec configuration),
  `timescale` (ticks a second of its packets' times), `language`, `name`,
  `video` (coded size, display size, the four H.273 colour code points, the mastering display and light levels, a rotation),
  `audio` (sample rate, channels, bit depth), `default_duration`,
  `codec_delay`, `seek_preroll` (nanoseconds, as Matroska stores them),
  `default`, `forced`.
- `Packet<'a>`: `track` (index into `Header::tracks`), `pts`, `dts`
  (only where the source has one), `duration`, `keyframe`, `discard_end`
  (ticks of decoded sound to drop from the end: the last packet of an
  Opus or Vorbis stream cut inside a packet), `data` (borrowed: a demuxer
  reuses one buffer), `origin` (where `data` lies in the source file,
  when the file holds these bytes in one run: a Matroska frame stored
  plainly. A copy written as a plan names the range instead of the
  bytes: `DOCS/formats/media.md`, "A copy read in slices").
- `MediaSink`: `start(&Header)`, `packet(&Packet)`, `finish()`, `done()`
  (the sink wants no more: a demuxer stops reading), `notes(&mut Notes)`.
  A muxer is a sink; a demuxer is a function from a `Source` to a sink,
  as the audio readers are (`read_matroska`, `read_ogg`,
  `read_flac_packets`, `read_mpegts`). Errors are the audio hub's
  (`MediaError` is `AudioError`).
- `Steps`: the same demuxers a unit at a time (`MatroskaReader`,
  `OggReader`, `FlacPacketReader`, `MpegTsReader`): `step(sink)` reads
  one element, page, frame or transport packet and says whether input
  remains; `end(sink)` flushes and finishes. The functions above are
  `stream::run` over them; `bridge::Pull` steps them to hand packets out
  one at a time as a `media::Demuxer`. A step that fails because its
  source's bytes have not arrived (`stream::awaits`) has passed nothing
  on and is taken again: the Matroska, Ogg and MPEG-TS readers keep to
  that, so a file can be fed to them a slice at a time
  (`stream::slices`).

Packet times are presentation times. A track whose decoder discards
output at the start (Opus pre-skip) has `codec_delay` set and its first
packet at minus that: Ogg writes `granule = pts + duration + pre-skip`,
Matroska writes `block time = pts + CodecDelay`, and into MP4 the bridge
moves the times on by the delay and the file gets an edit that skips it.

## Codecs

`media::stream::Codec` is an enum with an `Other(String)` case;
`codec.rs` holds the one table, both ways (`bridge::shared_codec` and
`stream_codec` map it to and from `media::Codec`):

| Codec | Matroska CodecID | MP4 sample entry | `private` |
|---|---|---|---|
| VP8 | `V_VP8` | `vp08` | none |
| VP9 | `V_VP9` | `vp09` | none, or Matroska's list of features (profile, level, bit depth, chroma); the bridge converts it to and from the shared model's eight-byte record |
| AV1 | `V_AV1` | `av01` | `av1C` payload |
| H.264 | `V_MPEG4/ISO/AVC` | `avc1` (`avc3` read) | `avcC` payload; packets are length-prefixed NAL units |
| HEVC | `V_MPEGH/ISO/HEVC` | `hvc1` (`hev1` read) | `hvcC` payload; packets are length-prefixed NAL units |
| MPEG-2 video | `V_MPEG2` | none | sequence header |
| MPEG-4 Visual | `V_MPEG4/ISO/ASP` | `mp4v` | |
| Theora | `V_THEORA` | none | three headers, Xiph-laced |
| Opus | `A_OPUS` | `Opus` | `OpusHead` (as in Ogg; `dOps` differs in byte order and is the MP4 side's to convert) |
| Vorbis | `A_VORBIS` | none | three headers, Xiph-laced (`media::xiph`) |
| FLAC | `A_FLAC` | `fLaC` | `fLaC` and the metadata blocks (`dfLa` holds the blocks without the marker) |
| AAC | `A_AAC` | `mp4a` | AudioSpecificConfig; packets are raw (no ADTS header) |
| MP3 | `A_MPEG/L3` | `.mp3` | none |
| MPEG audio layer II | `A_MPEG/L2` | none | none |
| AC-3 | `A_AC3` | `ac-3` | none |
| E-AC-3 | `A_EAC3` | `ec-3` | none |
| ALAC | `A_ALAC` | `alac` | magic cookie |
| SubRip | `S_TEXT/UTF8` | `tx3g` (rewritten) | |
| WebVTT | `S_TEXT/WEBVTT`, in WebM `D_WEBVTT/SUBTITLES` | `wvtt` | the file header, not in WebM; packets are identifier, settings and text, a line end between |
| ASS | `S_TEXT/ASS` | none | script header |

Any other Matroska CodecID is `Other("A_DTS")` and is written back as
it was; any other fourcc is `Other("MP4/dtsc")`.

## The filter

`media::stream::filter::Filter` sits between every demuxer and muxer and
carries out the shared stream-copy options (`media::options::CopyOptions`
in `ConvertOptions::copy`, turned into the filter's own `MediaOptions`
by `MediaOptions::from_copy`: the same fields, times in nanoseconds):

- `--no-audio` drops the audio tracks, `--no-video` the video tracks,
  `--no-subtitles` the subtitle tracks,
  and `--audio-track <n>` keeps only the nth audio track (from 1; a
  number the file does not have is an error). A video, audio or
  subtitle track that is asked for and that the target cannot hold
  refuses the copy (`Filter::take_refused`: every such track, for the
  converter to make a `StreamsUnsupported` of), unless
  `--drop-unsupported` asks for it to be dropped with a loss; a target
  that is sound alone leaves pictures and text out by its nature, and
  data tracks are left out, each with a loss. When no track is left the
  conversion fails.
- Into WebM, a text subtitle track of any form becomes WebVTT here, a
  packet at a time. A cut clips the cues at its two ends.
- `--rotate` and `--layout` are not honoured: Matroska and Ogg have no
  turn to state and one place for the index, so these pairs do not
  claim them and the command line warns that the flag has no effect.
- `--strip-metadata` drops tags, pictures, image attachments, track
  names, chapter titles, and the fields of a Vorbis comment header
  carried in a track's configuration.
- `--start` and `--end` (seconds, or `h:mm:ss.fff`). Nothing is decoded,
  so the cut starts at the last video key frame at or before `--start`
  (the output may begin up to one group of pictures early) and sound
  starts with the first packet at or after that key frame. Without video
  the sound starts at the first packet at or after `--start`. Opus is
  cut to the sample: packets from 80 ms before the cut are kept and the
  pre-skip is set to discard them. `--end` drops every packet presented
  at or after it; an Opus or Vorbis packet that straddles it is kept
  with `discard_end`. Times are moved so the output starts at zero, and
  chapters move with them.

The filter holds the packets since the last key frame until the cut is
known: one group of pictures of memory, refused past 512 MiB.

The same filter serves a source of the other model: `bridge::drain`
feeds it from any `media::Demuxer`, so `mp4 -> mkv --start 1:00` is cut
by these rules. Into MP4, MOV or M4A from this half there is no filter
in the way (`container::write_from` chooses the tracks and removes the
tags itself) and so no cut: it is refused, and the way is to convert,
then cut the MP4.

