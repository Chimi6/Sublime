# Ogg (Opus, Vorbis, FLAC, Theora)

Logical streams of packets laced into checksummed pages (RFC 3533).
`src/io/ogg`: `page.rs` (the header, the checksum, a page builder),
`codecs.rs` (which codec a stream announces; how many samples a packet
decodes to), `reader.rs` and `writer.rs` to and from the media hub
(its streaming half: `DOCS/formats/streaming.md`, and `DOCS/formats/media.md`
for how that meets MP4: `ogg`, `opus` and `flac` convert into `mp4`,
`mov` and `m4a`, and those into `ogg`, `opus` and `flac`, where the
codec is Opus or FLAC). `.opus` is its own format id for an Ogg file
of one Opus stream; `.ogg`, `.oga` and `.ogv` are `ogg`.

## Status

- `ogg` and `opus` to each other, to `mkv`, `webm` and `flac` (an Ogg
  FLAC stream becomes a FLAC file with the same frames), and into
  themselves with the filter's options: shipped, packets copied bit for
  bit.
- Into `ogg` from `mkv`, `webm` and `flac`; into `opus` from any of them
  that holds Opus: shipped.
- Theora is read (identified, timed, carried into Matroska) and not
  written.
- Decoded, with both the audio and the media family: `ogg` and `opus`
  to `wav`, `aiff`, `flac` and `mp3` (`converters::decode`, through
  `audio::decode` as `decodeAudio` decodes it); a FLAC stream into
  `flac` is copied as it is (`DOCS/formats/vorbis.md`,
  `DOCS/formats/opus.md`). A chained file is decoded link by link.
- Benchmarks: `DOCS/benchmarks/ogg-remux.md`.

Oracles (`tests/container_suite.rs`): fixtures from ffmpeg, opusenc and
`flac --ogg` demux to the packets ffmpeg reads (count, MD5, times);
round trips through every container keep bytes and times; a cut Opus
file is the exact number of samples asked for; `opusinfo`, `ogginfo`
and `flac -t` accept what is written, where they are installed (checked
by hand, recorded in the benchmark documents).

## Reading

Pages are found by `OggS`, checked against their CRC (a page that fails
is passed over with a warning; the packet it broke is dropped), and
split into packets by the segment table. A packet that spans pages is
gathered, capped at `limits::OGG_PACKET` (256 MiB). Streams are told
apart by serial number, at most `limits::OGG_STREAMS` (64).

- **Headers.** Opus: `OpusHead`, `OpusTags`. Vorbis and Theora: three.
  FLAC: the `0x7F FLAC` packet with the stream description, then the
  metadata packets it counts (or, with a count of zero, up to the first
  frame). The track's configuration is `OpusHead`; the three Vorbis
  headers Xiph-laced; `fLaC` and the stream description. Skeleton
  streams are ignored; any other codec (Speex, the first FLAC mapping,
  Kate, Dirac) is dropped and reported.
- **Comments** are FLAC's Vorbis comments (`io::flac::meta`), so tags
  cross between the three codecs and FLAC files unchanged; a
  `METADATA_BLOCK_PICTURE` field is a cover picture. The first stream's
  comments are the file's tags, a later stream's stay with its track.
- **Times.** Ogg times pages, not packets: a page's granule position is
  the sample count at the end of the last packet that ends on it. Each
  packet's length is counted from the packet (Opus from its TOC byte;
  Vorbis from the mode's block size and the block before, the modes read
  backwards from the end of the setup header; FLAC from the frame
  header) and times follow by adding. The first data page places the
  stream (its position less what it holds); a last page that ends short
  of its packets trims the last one (`discard_end`). An Opus packet's
  time is its position less the pre-skip, so the first is before zero.
- **Chained files.** A stream that begins after others ended is another
  link. A link with the same settings as a track of the first link
  (Vorbis: the same identification and setup headers) continues that
  track where it ended; its tags are dropped, and the few milliseconds
  each link marks to skip are played (warned). A link with different
  settings ends the reading, reported as a loss. A sink that decodes
  (`MediaSink::link` answers true: `audio::decode`'s) is told where each
  later link starts and with which headers, and takes a link of other
  settings too, so long as its codec, rate and channels are the first's:
  it makes its decoder again there and cuts the link's own start.
- **Theora.** One frame a packet, timed by counting at the stream's
  frame rate; a key frame is a packet whose second bit is clear.

## Seeking

A span that is decoded (`audio::decode::carried::pages`) is jumped to.
The file is bisected in probes of 16 KB (more where that shows no page) on the positions of the audio
stream's pages (its serial number, the checksum of each page that lies
whole in the probe), to the third page from the last that ends at or
before the start less the decoder's warm-up and a margin. There the
reader starts as after a lost page: the end of a packet begun earlier is
dropped, and the first page's position less what its packets hold says
where they lie. A Vorbis packet's length hangs on the block before it, so
the first whole packet counts as nothing and decodes to nothing, and the
next one's frames, the first given, are the whole decode's bit for bit.

The jump is believed when, on the first three pages of the file and on
the three landed on, every packet starts where the one before ends by the
lengths the decoder gives, and the pages seen on the way are in order of
position and sequence number. Otherwise the file is read from its start.
A page of a stream that did not begin the file is a later link of a
chain: it lies past every position of the first link, so a span in a
later link is reached by reading on from the end of the first.

Before the jump the way back from the landing to the pages read at the
start is looked at (`prove`): at about half the page's number, half of
that and so on, by the pages' own size, and page by page over the last
128 KB and the file's first 256 KB. The file is read from its start when a stretch shows

- **a page number that does not follow the last's** in the stretch: a page
  lost or damaged there, or a link that begins there;
- **a number or position below the start's or above the landing's**: a
  link that shares the serial number, whose numbers and positions start
  again (the way back leads to its first pages, whichever link is longer);
- **a first page (its flag), or a serial number that does not begin the
  file**: another link;
- **more bytes than the pages counted can take**: the same.

What cannot be known without reading the whole way: a page lost between
the stretches. A jump goes by the positions, which still count it, where a
whole decode joins what is left and runs early by as much. Links of one
serial number whose pages change in size so sharply that the way back
steps over the later link's beginning, onto pages that happen to be in
order, are missed too. So every span jumped to says how its start was
found: in `notes` of `decodeAudio`'s summary and in the command line's
debug log. It is no warning and no loss, since a healthy file's jump has
nothing wrong with it.

## Writing

Each track is a logical stream; first pages of all streams, then the
remaining headers, then data pages of at most a second of sound, 32 KiB
or 255 segments. Granule positions are counted from the packets, never
taken from the times they arrived with, so they are exact whatever
container the packets came from (Matroska keeps milliseconds). The
comment header is built from the hub's tags (a Vorbis stream keeps its
vendor string; an Opus and a FLAC stream get ours), pictures as
`METADATA_BLOCK_PICTURE` (Opus, Vorbis) or picture blocks (FLAC). The
last page carries the end-of-stream flag and the trimmed position.
Serial numbers are a checksum of the header packets and the first audio
packets (512, or 32 KiB of them; nothing is written until they are here),
counting on from stream to stream: they differ from file to file, so files
can be put end to end, and the same input writes the same bytes.

## Cutting Opus

`--start` keeps the packets from 80 ms before the cut and sets the
pre-skip in `OpusHead` to what lies before it; `--end` sets the last
page's position inside its last packet. The result plays the exact
samples asked for (`tests/container_suite.rs`, `opus_is_cut_to_the_sample`),
and the same cut survives Matroska (CodecDelay, DiscardPadding) and
back. Vorbis starts at a packet (about 20 ms) and ends at the sample.

## FLAC files and Ogg FLAC

`io::flac::stream` reads a FLAC file's frames as packets without
decoding: a frame does not state its length, so its end is the next
frame header that parses, continues the numbering, and is preceded by
the CRC-16 of everything since the last. A cut FLAC file keeps its
frames' numbers (they no longer start at zero; decoders accept it,
`flac -t` included) and gets its new length, and no MD5, in the stream
description.

## Not done

- Vorbis, Opus and Theora are not decoded; Theora is not written.
- A copy's cut (`--start` into another container) reads from the start;
  a decoding's jumps (above).
- Opus channel mapping families are carried, never interpreted; R128
  gain tags are tags like any other.
- A chained file is not written as a chain, and multiplexed streams are
  written page by page as each fills, without a Skeleton.
