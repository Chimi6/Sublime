# Opus

Opus (RFC 6716, with the corrections of RFC 8251): packets of 2.5 to 120
ms, each frame coded by SILK (linear prediction for speech, at 8, 12 or
16 kHz inside), by CELT (a lapped transform of 21 bands) or by both
(hybrid: SILK below 8 kHz, CELT above), always decoded to 48 kHz. Carried
in Ogg (RFC 7845: `OpusHead`, `OpusTags`, then audio) and in Matroska
and WebM (CodecPrivate is the `OpusHead`). Sublime decodes it with its
own decoder (`src/io/opus`); there is no encoder. A file of one Opus
stream in Ogg is its own format id, `opus`.

## Status

- Decoding: shipped. `opus`, `ogg`, `mkv` and `webm` holding Opus to
  `wav`, `aiff`, `mp3` and (from `opus` and `webm` directly, from `ogg`
  and `mkv` through the stream copy's pairs, when the input is a file)
  `flac`. Needs both the audio and the media family.
- SILK, CELT and hybrid frames; every frame size (2.5, 5, 10, 20, 40 and
  60 ms) and packets of up to 120 ms; mono and stereo, a stereo stream
  decoded to mono and a mono one to stereo; the redundant CELT frames an
  encoder puts at a switch between modes; channel mapping families 0, 1
  (up to 8 channels, Vorbis's order), 2 and 255 (one or more streams of
  one or two channels mapped by the header's table); the pre-skip and
  the output gain.
- Encoding: not written.

## The decoder

`Decoder::new(opus_head)`, then `decode(packet, &mut planes) -> frames`:
planar `f32` at 48 kHz, full scale at 1.0, unclipped, the pre-skip
dropped from the stream's start and the output gain applied. `reset()`
returns it to the state after `new`, pre-skip included. `final_range()`
gives the range coder's state after the last packet: equal to what the
encoder reports when every symbol was read as it was written, which is
how the conformance vectors are checked.

- `range.rs`: the range decoder (section 4.1).
- `packet.rs`: the TOC byte and the four framings, and the
  self-delimited framing of the streams of a multistream packet.
- `silk/`: the SILK decoder in the reference's fixed point (`fixed.rs`):
  the frame's indices, the shell-coded excitation, gains, line spectral
  frequencies to the prediction filter, the long- and short-term
  synthesis, stereo unmixing, and the resampler to 48 kHz. Its output is
  the reference's to the sample.
- `celt/`: the CELT decoder in floating point, as the reference's float
  build: energies, the bit allocation (integer, as specified), the band
  shapes (pyramid vector quantisation, splitting, folding, spreading,
  stereo angles), the inverse transform, the pitch post-filter and
  de-emphasis.
- `stream.rs`: one stream's packets through SILK, CELT or both, with
  the redundant frames and their cross-fades.
- `tables.rs`: generated from the RFC's own source by
  `scripts/gen-opus-tables.py`.

Hostile input: a packet whose framing is broken is an error, and the
decoder is left as it was; anything inside a frame decodes to something
(the range decoder reads zeros past the end), never a panic; a header
whose mapping names a stream it does not have is refused.

## Oracles

- `tests/opus_vectors.rs` (by hand, with the RFC 8251 conformance
  vectors in `OPUS_VECTORS`): all twelve vectors (SILK, hybrid and CELT
  at every bandwidth and frame size, mono and stereo, hundreds of mode
  switches with redundant frames), 21,000 packets: every packet's final
  range equals the encoder's, and the output is the reference's to
  within one 16-bit step (bit-exact for the three SILK-only vectors; 99
  to 109 dB signal to difference on the others).
- `tests/opus_decode.rs` against libopus (opusdec `--float`): files
  opusenc wrote in every mode (SILK narrowband 20 ms, wideband 60 ms,
  stereo 40 ms; hybrid 10 and 20 ms; CELT 2.5, 5 and 20 ms; 5.1; an
  output gain) and a WebM of ffmpeg's libopus (`tests/fixtures/opus`,
  `scripts/gen-opus-fixtures.sh`). Every 13th frame is kept; ours must be
  within 2e-6 of full scale. Measured over every sample: SILK equal to
  the sample, hybrid and CELT at most 2.4e-7 apart (134 to 144 dB).
- Damaged headers and packets (bytes changed, cut) never panic, in a
  build with overflow checks.

## Not done

- Concealment of lost packets, and the forward error correction (LBRR)
  frames a packet may carry for the one before: read past, not used.
- An empty frame (discontinuous transmission) is silence where libopus
  conceals it with comfort noise, and a switch between SILK and CELT
  made without a redundant frame starts the new mode cold where libopus
  fades from a concealed frame of the old one. libopus's encoder does
  not make the latter; the decoder counts both (`concealed()`) and the
  converter reports them as a loss.
- Mapping family 3 (ambisonics with a demixing matrix) is refused.
- Chained Ogg Opus is decoded link by link by `audio::decode`
  (`decodeAudio` and the command line): each link's `OpusHead` makes the decoder again and its
  pre-skip is dropped, as opusfile does; a link of another channel count
  ends the decoding there, with a warning.
