# ALAC

Apple Lossless, as Apple's open-source reference describes it
(`ALACDecoder.cpp`, Apache-2.0, 2011). A track's setup is the 24-byte
`ALACSpecificConfig` (the "magic cookie", in an MP4 sample entry's
`alac` box): frames a packet (4096 from Apple's encoder), bit depth,
the Rice coder's three tuning values, channels and rate. A packet is a
run of elements in AAC's syntax (single channel, pair, low-frequency
channel, end), each either the samples stored plainly or an adaptive
Rice-coded residual run through an adaptive LPC predictor whose
coefficients follow the sign of each error; a pair is mixed (weight and
shift), and the low bytes of 24- and 32-bit samples may be stored apart
("bytes shifted"). Sublime decodes it with its own decoder
(`src/io/alac`).

## Status

- `m4a` with ALAC to `wav`, `aiff`, `flac` and `mp3`: shipped
  (`src/converters/m4a.rs`). Samples keep their depth: 16, 20, 24 or 32
  bits, one to eight channels in Apple's arrangements, given in WAV's
  order with the speaker layout.
- Bit for bit against ffmpeg's decoder on ffmpeg's encoder's files,
  16 and 24 bits, mono to 7.1 (`tests/m4a_suite.rs`, and by hand over
  every channel count from one to eight at both depths).
- Not encoded: ALAC is read only. Not read from CAF files (no CAF
  reader).
- 20-bit streams follow the same code as the others (the depth only
  sets widths), but no encoder at hand writes one, so none is tested.
- A cookie of more than 65,536 frames a packet is refused (Apple's
  encoder writes 4096; ffmpeg allows 16 million, which would size the
  buffers from the file).
