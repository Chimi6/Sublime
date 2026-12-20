# Vorbis

Vorbis I (the Xiph.Org specification, frozen with libvorbis 1.0 in
2002): a lapped transform of two block sizes, each block's spectrum the
product of a floor (the envelope, type 0 or 1) and a residue (the
detail, type 0, 1 or 2), coded with Huffman and vector codebooks the
stream's setup header defines. Carried in Ogg (three header packets,
then audio) and in Matroska and WebM (the three headers laced in
CodecPrivate). Sublime decodes it with its own decoder (`src/io/vorbis`);
there is no encoder.

## Status

- Decoding: shipped. `ogg`, `mkv` and `webm` holding Vorbis to `wav`,
  `aiff` and `mp3` through the audio hub (`converters::decode`), and to
  `flac` through the stream copy's pairs, which decode a Vorbis or Opus
  stream that a FLAC file cannot hold when the input is a file
  (`converters::media`). Needs both the audio and the media family.
- All of Vorbis I: codebooks of lookup types 0, 1 and 2 (ordered and
  sparse lengths), floors 0 and 1, residues 0, 1 and 2, channel coupling,
  several submaps, and block sizes from 64 to 8192 with the windows that
  join long and short blocks.
- Encoding: not written.

## The decoder

`Decoder::new(identification, comment, setup)` from the three header
packets, then `decode(packet, &mut planes) -> frames`: planar `f32`, full
scale at 1.0, unclipped. A packet completes the frames from the middle
of the block before to the middle of its own, so the first packet (and
the first after `reset`) yields none. Channels are in Vorbis's order (5.1:
front left, centre, front right, rear left, rear right, LFE); the
converter puts more than two channels in WAV's order with the speaker
mask WAV implies. What a stream's granule positions say to drop at its
end is the container's (`discard_end`), and the converter applies it.

Hostile input: the setup header's codebooks, floors and residues share a
budget of 2^24 entries and values (`codebook::SETUP_BUDGET`); a packet
that ends early decodes as far as it goes, as the specification says; a
header that is not one, or a packet that is not audio, is refused or
passed over.

## Oracles

`tests/vorbis_decode.rs` against libvorbis, on files oggenc (libvorbis)
and ffmpeg's own encoder wrote (`tests/fixtures/vorbis`,
`scripts/gen-vorbis-fixtures.sh`): mono, stereo and 5.1, 8, 44.1, 48 and
96 kHz, quality -1 to 9. Every 13th frame of libvorbis's float output is
kept beside each file; ours must be within 3e-6 of full scale. By hand
(`cargo test --release --test vorbis_decode measure -- --ignored
--nocapture`), over every sample, against libvorbis and ffmpeg's own
decoder: the largest difference is 1.2e-7 to 2.4e-7 of full scale, the
signal to difference ratio 135 to 137 dB (float rounding: the two
decoders do the same arithmetic in another order).

Floor 0 is written to the specification and checked by a unit test of
its curve; no encoder in use writes it (libvorbis has written floor 1
since before 1.0), so no fixture has it.

## Not done

- Encoding.
- Chained Ogg Vorbis (streams one after another in a file) is decoded
  link by link by `audio::decode` (`decodeAudio`): each link's headers
  make the decoder again, as libvorbis does, so a chain is its links'
  samples one after the other; a link of another rate or channel count
  ends the decoding there, with a warning (oggdec stops there too). Links
  are told apart by their serial numbers, as libvorbis tells them: a
  chain whose links share one is no valid Ogg file, and its length is
  read wrong. The length of a chain is not known before it is decoded.
- A stream whose first page's granule position is less than its packets
  decode to (a cut file's) starts that much later in `audio::decode`, as
  libvorbis cuts it (`tests/fixtures/vorbis-cut`). libvorbis cuts only
  what the page's last packet decodes to, so a first page of more than
  two packets with a cut larger than that is cut whole here and partly
  there; ffmpeg cuts nothing.
