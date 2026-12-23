# MPEG transport stream (`src/io/mpegts`)

Reading only. `read_mpegts(source, sink)` demultiplexes one program of a
transport stream (ISO/IEC 13818-1: `.ts`, `.m2ts`, `.mts`) into the media
hub's streaming half (`DOCS/formats/streaming.md`; a transport stream also
converts into `mp4`, `mov` and `m4a` through `stream::bridge`, with the
stream's own decode times: `DOCS/formats/media.md`): a `Header` of tracks, then packets in the
file's order. Nothing is decoded. The source is read once, front to back,
so a pipe works as a file does; memory is a 64 KiB window on the source,
the PES packet in progress of each stream, and (until the header is sent)
the packets waiting for it.

## Transport packets (`packets.rs`)

- Packets are 188 bytes behind the sync byte `0x47`. The distance from
  one to the next is found from the sync bytes at the start of the file:
  188, 192 (M2TS: four bytes of arrival time before each packet, which
  are not read) or 204 (sixteen bytes of error correction after each,
  not checked).
- Bytes that are no packet are passed over, with a warning, until three
  sync bytes in a row are found at the stream's spacing. A search that
  finds nothing in 1 MiB ends the reading there with a warning: what was
  read is kept. A file that ends inside a packet loses the piece, with a
  warning.
- Before the packets an access unit or audio frame begins in, the
  reader tells its sink where the transport packet lies that its PES
  packet starts in (`MediaSink::unit`; for an audio frame cut across
  PES packets, the one its first byte is in): going on from there
  (`jump`) hands the same packets over again, which is how a file
  opened for its packets reads them (`media::scan`).
- A packet marked by its sender as damaged (`transport_error_indicator`)
  is dropped, and with it the PES packet or section it was part of. A
  packet whose adaptation field claims more than the packet holds is
  dropped.
- The continuity counter is checked for each PID. A packet sent twice is
  taken once. A gap drops the PES packet in progress and what the audio
  framer held of the ones before, with one warning for the stream; the
  next PES packet starts afresh. A gap the adaptation field announces
  (`discontinuity_indicator`) is accepted without one.
- The program clock reference is read from the adaptation fields of the
  program's PCR PID and used for one thing: a clock that goes back, or
  on by more than ten seconds, is reported as a discontinuity. No packet
  is timed by it.

## Program tables (`psi.rs`)

- Sections are put back together from the packets of a table's PID:
  the pointer field, several sections in one packet, a section across
  several packets, stuffing after the last. A section must pass its
  CRC-32 (the MPEG-2 one); one that fails is ignored with a warning, and
  the next copy of the table is used.
- The first program association table (PID 0) names the programs and the
  PID of each one's map. The program read is the first whose map
  arrives and names at least one stream. When the table lists more than one program, a warning says
  how many there are and which is read; the others' streams are not
  read. At most 64 programs' maps are watched for.
- The program map gives each stream's PID, type and descriptors. The ISO
  639 language descriptor (`0x0A`) becomes `Track::language` (lower
  case, as stored: `eng`, `fra`). A map that changes later is reported
  and not followed: the streams named first are the ones read. An entry
  that gives a stream the PID of a table, of another stream, or the null
  PID is ignored with a warning.

Stream types read:

| Type | Carries | `Codec` |
|---|---|---|
| `0x02` | MPEG-2 video | `Mpeg2Video` |
| `0x03`, `0x04` | MPEG audio; the layer is the first frame header's | `Mp3`, `Mp2` (layer I: `Other("A_MPEG/L1")`) |
| `0x0F` | AAC in ADTS | `Aac` |
| `0x1B` | H.264 | `H264` |
| `0x24` | HEVC | `Hevc` |
| `0x81` | AC-3 (ATSC, Blu-ray) | `Ac3` |
| `0x87` | E-AC-3 (ATSC) | `Eac3` |
| `0x06` with an AC-3 descriptor (`0x6A`) or an `AC-3` registration | AC-3 (DVB) | `Ac3` |
| `0x06` with an E-AC-3 descriptor (`0x7A`) or an `EAC3` registration | E-AC-3 (DVB) | `Eac3` |

For the AC-3 family the codec is what the first frame's `bsid` says, not
what the map says. Every other stream is reported as a loss that names
its kind, type and PID (`the DVB subtitle stream (type 0x06, PID 258) is
not carried`) and its packets are skipped. A program with no stream that
can be read is refused.

## PES packets (`pes.rs`, `reader.rs`)

- A PES packet starts in the packet that has `payload_unit_start` set
  and ends at its stated length or, when it states none (video), where
  the next one starts or the file ends. One that states more than it
  has ends where the next starts; one that states less is cut at what it
  states.
- PTS and DTS are 33-bit counts of 90 kHz ticks. Each is taken as the
  value nearest the stream's time before it, so a recording that passes
  the 26.5-hour wrap keeps counting up. Tracks have `timescale` 90000.
- Times are moved so the earliest first packet of any track is at zero.
  A track that starts later keeps its offset; the first video packet's
  `dts` may be below zero when its pictures are reordered.
- `Packet::dts` is set for video when the PES header has a DTS, and left
  `None` otherwise (and always for audio).
- A video PES packet without a PTS takes the time of the one before it,
  with a warning; before any time has been seen it is dropped. Audio
  frames before the stream's first PTS are dropped with a warning.
- A PES packet of a stream whose packets are scrambled drops the stream,
  with a loss. PES packets in progress are capped at `MAX_PACKET_BYTES`
  (256 MiB) over all streams together; one that passes it is dropped
  with a warning.

## The header

A transport stream states no codec configuration ahead of its data. The
packets of every stream are held until each stream has shown its own
(below); then `start` is called once and the held packets follow in the
file's order. The wait is bounded at 4096 packets or 32 MiB: past either,
and at the end of the file, a stream that has shown nothing is dropped
with a loss, and the rest go on. If no stream shows a configuration the
file is refused.

`Header::duration` is `None`: the stream does not state one, and the
file is not read ahead to find its last time stamp. `Track::id` is the
stream's PID. There are no tags, chapters or attachments.

## H.264 and HEVC (`video.rs`, `avc.rs`, `hevc.rs`)

- Each PES packet is taken as one access unit and becomes one packet:
  the NAL units between Annex B start codes, each behind a four-byte
  length, as MP4 and Matroska store them. Access unit delimiters are
  dropped; everything else is kept, parameter sets included.
- `Track::private` is an `avcC` (AVCDecoderConfigurationRecord) or
  `hvcC` (HEVCDecoderConfigurationRecord) made from the parameter sets
  seen up to and in the first access unit that completes the set: SPS
  and PPS, and VPS for HEVC (up to 16 of each kind, each distinct).
  For H.264 it is byte for byte what ffmpeg writes into Matroska for the
  same stream. The `hvcC` states `array_completeness` 0 (the sets are
  also in the stream), no minimum spatial segmentation, parallelism
  type 0, and no frame rate: it is not the bytes ffmpeg writes, which
  claims the arrays complete and works those fields out.
- Access units before the configuration is complete are dropped (no
  decoder could use them), with a warning that counts them.
- `Track::video` has the picture's size from the first SPS with its
  cropping (conformance window) applied; `display_width` and
  `display_height` when the VUI states samples that are not square; and
  `colour` (matrix, transfer, primaries, range) when the VUI has a video
  signal type. For HEVC the VUI lies after scaling lists and reference
  picture sets, which are parsed past; an SPS this reader cannot follow
  that far still gives the size, without colour.
- An SPS that is damaged or states a size no picture has (zero, or over
  65 535 either way) drops the stream with a loss.
- Key frames: H.264, an IDR slice (NAL type 5), or a recovery point SEI
  whose `recovery_frame_cnt` is 0 (open groups of pictures in
  broadcasts); HEVC, any IRAP slice (NAL types 16 to 23).

## MPEG-2 video (`mpeg2.rs`)

Each PES payload is one packet, as it is. `Track::private` is the first
sequence header with the extensions straight after it (what Matroska's
`V_MPEG2` stores); the size comes from it, and a display size from its
aspect ratio code when that differs from the coded size. A packet is a
key frame when a sequence header precedes its first picture or that
picture is intra-coded. Payloads before the first sequence header are
dropped with a warning.

## Audio (`frames.rs`)

With both the audio and the media family, a transport stream's sound
converts to `wav`, `aiff`, `flac` and `mp3` (an MP3 track into `mp3` is
copied: `DOCS/formats/mp3.md`; `converters::decode`,
through `audio::decode` as `decodeAudio` decodes it: AAC and MP3; AC-3,
E-AC-3 and MPEG-1 Layer II are refused by name).

A PES packet holds any number of frames, and a frame may lie across two.
The stream's bytes are cut at the frame headers, one packet a frame:

- **AAC (ADTS)**: the 7-byte header (9 with its CRC, which is not
  checked) is taken off; the packet is the raw AAC frame.
  `Track::private` is the two-byte AudioSpecificConfig made from the
  first header (object type, rate index, channel configuration).
- **MPEG audio**: layers I, II and III of MPEG-1, MPEG-2 and "2.5"; the
  frame length comes from the header's bit rate, rate and padding.
- **AC-3**: the frame length comes from `fscod` and `frmsizecod`;
  channels from `acmod` and `lfeon`.
- **E-AC-3**: the frame length is `frmsiz`; samples are 256 a block.
  Frames of a dependent substream, and of substreams other than 0, are
  kept in the packet of the independent frame before them.

`Track::audio` has the rate and channels of the first frame.
Every packet is a key frame and has a `duration`.

Times: the first frame that starts in a PES packet has the packet's
PTS; each frame after counts on by its samples (1024; 1152, 576 or 384;
1536; 256 a block). The count is kept in samples and turned into ticks
from the PES packet's time each time, so a rate that does not divide
90 000 (44.1 kHz) is at most half a tick off and never drifts.

A header is believed at once while the stream is in step. At the start
and after damage, a header counts only when another that agrees with it
follows its frame; bytes that are no frame are passed over with a
warning.

## Not handled

- **More than one program.** One is read; the rest are dropped with a
  warning. There is no way to choose which.
- **Scrambled streams** (conditional access): dropped with a loss.
- **Subtitles and data**: DVB subtitles, teletext, PGS, SCTE-35, timed
  metadata, private sections. Reported as losses.
- **Other codecs**: AAC in LATM (`0x11`), MPEG-1 video (`0x01`), MPEG-4
  Visual, VVC, VC-1, DTS and DTS-HD, TrueHD, LPCM, Opus, and Blu-ray's
  E-AC-3 type (`0x84`). Reported as losses.
- **Timing from the PCR.** Packets are timed by PTS and DTS alone. At a
  discontinuity the times are kept as the stream states them (they jump);
  nothing is spliced into one line.
- **Duration.** `Header::duration` is always `None`, for a file as for a
  pipe.
- **Video PES packets that are not one access unit.** A stream that
  packs several access units into a PES packet, or cuts one across two,
  gives packets that are not access units. H.264 coded as fields with a
  PES packet for each field gives two packets a frame.
- **Parameter sets that change.** The configuration holds the first;
  later ones stay in the packets (in-band) and are not announced.
- **A program map that changes.** Streams added later are not read.
- **ADTS frames of several raw data blocks**: dropped with a loss. AAC
  whose channel layout is in a program config element (channel
  configuration 0) drops the stream with a loss.
- **MPEG audio in the free format** (no bit rate in the header): not
  recognised as frames.
- **E-AC-3 channel counts** come from the independent substream alone:
  a 7.1 stream made of 5.1 and a dependent substream is described as
  six channels. Dependent substreams were checked against frames built
  by hand only; ffmpeg does not encode them.
- **`default_duration`** (a frame rate) is not set for video.
- **Arrival times of M2TS and the error correction bytes of 204-byte
  packets** are passed over.
- **Seeking.** The reader never seeks, whatever the source.

## Tests

- Unit tests beside each part, on packets, sections, PES packets,
  parameter sets and frames built by hand, and `tests.rs` for the
  demultiplexer as a whole on streams built a packet at a time.
- `tests/mpegts.rs` reads the fixtures in `tests/fixtures/ts`
  (`scripts/gen-ts-fixtures.sh`: ffmpeg's libx264, libx265, mpeg2video,
  aac, libmp3lame, mp2, ac3 and eac3 encoders through its MPEG-TS muxer)
  and compares with the listing beside each: ffprobe's packets of the
  stream for times and key frame flags, and the same packets after
  ffmpeg has copied them into Matroska for sizes and MD5s, since
  Matroska stores what the hub does. Every packet's bytes match.
- `tests/fixtures/ts/hostile` (`scripts/gen-ts-hostile.py`) holds
  streams that are damaged or state what they do not hold; each must end
  in an error or a reading no larger than the file. The fixtures are
  also cut, changed and thinned at random (a fixed seed) and read.
