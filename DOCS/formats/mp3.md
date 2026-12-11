# MP3

MPEG audio Layer III: ISO/IEC 11172-3 (MPEG-1: 32, 44.1 and 48 kHz),
13818-3 (MPEG-2: half those rates) and the unofficial "2.5" (a quarter).
A stream is frames, each four bytes of header, side information, and
main data that may begin in the frames before it (the bit reservoir). A
frame holds two granules (one below MPEG-1) of 576 lines a channel:
scalefactors, then the lines in Huffman codes. A file may wrap the
stream in tags: ID3v2 before it, APEv2 and ID3v1 after it.

## Status

- `mp3` to `wav`, `aiff` and `flac`: shipped. Our own decoder
  (`src/io/mp3`), a frame at a time, in the memory of one frame.

Oracles (`tests/mp3_suite.rs`):

- The Layer III conformance streams of ISO/IEC 11172-4 and 13818-4
  (`tests/fixtures/mp3/conformance`, as minimp3 ships them with the
  reference decoder's output): every sample within one 16-bit step of
  the reference and the root mean square difference under the
  standard's limit for a fully accurate decoder (2^-15 / sqrt(12) of
  full scale; ours is 0.01 to 0.11 of a step against 0.29 allowed, the
  references being rounded to 16 bits themselves). They cover every
  block type and mixed blocks, every Huffman table, scalefactor sharing,
  free format, every channel mode of MPEG-1 (mid/side and intensity
  stereo among them) changing from frame to frame, and MPEG-2.
- Files LAME wrote (`tests/fixtures/mp3/lame`,
  `scripts/gen-mp3-fixtures.sh`) at every sample rate of the three
  standards, constant and variable bitrate, free format, with a
  checksum: the same number of samples as `lame --decode` gives (what
  the encoder added around the audio is cut away) and the same samples
  but for rounding.
- A stream read once decodes as a file does; tags are read from ID3v2,
  APEv2 and ID3v1; cut anywhere or with bytes changed, nothing panics.

## The decoder

`header.rs` reads the frame header and the description frame
(`Xing`/`Info` with LAME's extension, or `VBRI`); `decode.rs` one frame:
side information, the reservoir, scalefactors (MPEG-1's and MPEG-2's
schemes), Huffman decoding (`huffman.rs` builds two-level lookup tables
once from the codes in `codes.rs`, which the encoder writes with),
requantisation, mid/side and intensity stereo, reordering of short
blocks, alias reduction, the inverse transform with its four windows,
and the synthesis filter (`filter.rs`: the 32-point cosine transform by
halving, then the 512-tap window). Single precision throughout.

`reader.rs` finds the frames: a frame is one when another of its stream
follows it, when it follows one, or when the file or a tag ends it, so
junk and tags between frames are passed over (with a warning for what is
neither). A file is scanned once for its frame count before decoding, so
the output's length is stated up front and a WAV is written as it is
decoded; a stream read once is not, and its length is found at the end.

Gapless: when the first frame is LAME's description, the samples the
encoder put before the audio (its delay, plus the 529 the decoder's
filters hold back) and after it are cut, and the output has exactly the
samples that were encoded. Without it nothing is cut.

A frame whose side information is damaged, or whose data begins in
frames that were never seen (a file cut from the middle of a stream),
decodes to silence, with a warning; a failed checksum is warned of and
the frame decoded as it is.

`codes.rs` (the Huffman codes and the synthesis window, tables of the
standard) is generated: `scripts/gen-mp3-tables.py`.

## Not done

- Layer I and Layer II are refused, by name.
- MPEG-2's intensity stereo is written from the standard and no stream
  at hand uses it (no encoder we have writes it); MPEG-1's is covered.
- The output is 16-bit, rounded, clipped at full scale (clipped samples
  are counted in a warning). There is no dither and no float output.
- A stream that changes its sample rate is read to the change; one that
  changes between mono and stereo is given the channels of its first
  frame throughout.
- ID3v1 and APE tags are read only from a file, not from a stream read
  once; Lyrics3 is passed over.
