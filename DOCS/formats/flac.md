# FLAC

The Free Lossless Audio Codec: the marker `fLaC`, metadata blocks (the
stream description first), then frames. A frame holds one block of
samples for every channel; each channel is a subframe coded as a
constant, verbatim samples, or a predictor (one of five fixed ones, or
a linear predictor of up to 32 coefficients) with its residual in Rice
codes. Two channels may be coded as left and side, side and right, or
mid and side. Sublime decodes all of it and encodes with its own
encoder (`src/io/flac`), a frame at a time both ways.

## Status

- `flac` to `wav` and `aiff`: shipped, bit for bit.
- `wav` and `aiff` to `flac`: shipped, with `--effort fast|balanced|max`.
  Benchmarks against `flac`, ffmpeg and the Rust crates:
  `DOCS/benchmarks/wav-flac.md`.

Oracles (`tests/audio_suite.rs`, fixtures in `tests/fixtures/flac`
written by the reference encoder at every level and with odd settings):
31 streams decode to what `flac -d` decodes (an MD5 over the samples),
as a file and as a stream; every fixture of every audio format,
encoded at every effort, decodes back to its samples; the signature
our writer stores is the MD5 of the reference decoder's output; none
panics when damaged. `flac -t` verifies our streams where it is
installed. Frames no encoder at hand writes (escaped partitions,
variable block sizes) are built by hand in `decode.rs`'s tests.

## The decoder

- Every subframe kind; Rice partitions with 4- and 5-bit parameters and
  escaped (raw) partitions; wasted bits; the three stereo
  decorrelations; 4 to 32 bits a sample (a 32-bit stream's side channel
  is 33 bits and has its own path); any block size, fixed or variable;
  any sample rate the header can state.
- Both checksums: a frame whose CRC-16 does not match is an error.
- The stream's MD5 signature is checked against the decoded samples; a
  mismatch is reported as a loss (the file is damaged, or was written
  wrongly). A stream with no signature has nothing to check.
- Tags from the Vorbis comment block, pictures from PICTURE blocks, the
  speaker mask from the `WAVEFORMATEXTENSIBLE_CHANNEL_MASK` tag (the
  channel count's own assignment otherwise).
- An ID3v2 tag before the marker is passed over; stray bytes after the
  last frame (an ID3v1 tag) are dropped with a warning.
- A frame is decoded from a window on the file that grows only for a
  frame larger than it; a frame cut by the window's end is decoded
  again once more has been read. Memory is the window (256 KiB) and one
  block.

## The encoder

One table says what each effort tries (`Params::new` in `encode.rs`):

| | fast | balanced | max |
|---|---|---|---|
| block (up to 48 kHz / above) | 2304 / 4608 | 4096 / 8192 | 4096 / 8192 |
| predictors | fixed | fixed, linear to order 12 | fixed, linear to order 12 |
| fits of the linear predictor | none | 1 (Tukey window) | 9 (whole, halves, thirds, the block less each third) |
| predictors run and coded | 1 | 2 (linear, fixed) | 3 (two linear, fixed) |
| Rice partition order, up to | 4 | 6 | 6 |
| stereo | pairing estimated | pairing estimated | every pairing compared |

- A linear predictor is fitted by windowing the block, its
  autocorrelation, and the Levinson-Durbin recursion, which gives
  every order at once; coefficients are quantised to the precision
  libFLAC uses (so 16-bit streams decode in 32-bit arithmetic), with
  the rounding error carried from each coefficient to the next.
- With one fit, the order is the one its own error expects cheapest.
  With several, the fits cannot be compared by their own errors (each
  is measured under its own window), so every order of every fit is
  ranked by the energy it leaves in each of eight stretches of the
  block, computed exactly from the block's covariance without running
  the predictor (`lpc::Covariance`); only the best few are run. This is
  what lets max try nine fits for the cost of two.
- A candidate whose residual is, by its sum alone, clearly larger than
  the best so far is dropped before its partitions are searched.
- Rice partitions: every partition order is costed from one pass (sums
  of the finest partitions, merged upward), then the order chosen is
  counted exactly and each parameter moved to a neighbour where that is
  fewer bits.
- Stereo: a pairing (left and right, left and side, side and right, or
  mid and side) is picked from each channel's second-order
  residual, in fast and balanced, and its two channels are coded. Max
  codes all four channels with one fit each, compares the four pairings
  by their coded size, and codes the two channels of the cheapest
  thoroughly: every pairing is compared on an equal footing, and the
  nine fits are spent only on the two channels that are written.
- Constant blocks and wasted bits are found first.
- Frames are encoded on every core by a pool of threads and written in
  order, with at most three blocks in flight a thread; the MD5 is taken
  on a thread of its own. One thread where there are none
  (WebAssembly).
- The streams are subset streams with a fixed block size, the
  signature, the tags as Vorbis comments (vendor `Sublime`), the
  pictures as PICTURE blocks (a picture whose tag did not state its
  size is measured from its PNG or JPEG header), and the speaker mask
  tag when the layout is not the channel count's own.
- The stream description holds what is only known at the end
  (signature, frame sizes, the length of a stream that did not state
  one). It is written unset and amended once the file is whole
  (`Context::amend`); to a pipe it stays unset, with a warning, as
  `flac` leaves it.

## Not done

- No seek table and no padding are written (a player seeks by
  bisection; a tagger must rewrite the file to grow the tags).
- Variable block sizes are decoded and never written; neither are
  escaped partitions.
- A 32-bit stereo stream is coded without mid and side (its side
  channel would need 33 bits).
- Float input becomes integers (32-bit float to 24 bits, 64-bit to 32),
  clipped at full scale: reported as a loss. More than 8 channels and
  rates past 1,048,575 Hz are refused.
- Cue sheets, seek tables and application blocks are not carried.
- Ogg FLAC is not read.
