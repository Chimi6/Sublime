# AAC

MPEG-4 Advanced Audio Coding, ISO/IEC 14496-3 subpart 4. A stream is
access units ("raw data blocks") of 1024 samples a channel, each a run
of elements: a single channel, a channel pair, a low-frequency channel,
coupling, data, fill, and an end marker. A channel's element carries its
window sequence (one long window or eight short ones, two window
shapes), scale factors, temporal noise shaping filters, pulses and the
quantised spectrum in eleven Huffman codebooks; a pair may code bands as
mid and side or by intensity, and any band may be noise (perceptual
noise substitution). The setup is an `AudioSpecificConfig`: in an MP4
file's `esds` box, or restated in every ADTS frame's header (`.aac`).
Sublime decodes it with its own decoder (`src/io/aac`).

## Status

- `aac` (ADTS) to `wav`, `aiff`, `flac` and `mp3`: shipped. An ID3 tag
  before the frames is kept; bytes between frames are passed over with a
  warning; a damaged frame is silence, with a warning.
- `m4a` (AAC, ALAC, FLAC or MP3 tracks) to `wav`, `aiff`, `flac` and
  `mp3`: shipped (`src/converters/m4a.rs`, with the audio and media
  families). The edit list says which samples play: the encoder's
  priming is cut at the start and its padding at the end (ffmpeg cuts
  the first and keeps the second).
- AAC-LC: every tool of the profile (block switching, both window
  shapes, TNS, mid/side and intensity stereo, PNS, pulse data), one to
  eight channels in the numbered arrangements (1 to 7, 11, 12) or a
  program configuration's, every sampling rate of the standard.
- HE-AAC (v1, spectral band replication; v2, with parametric stereo):
  **not decoded**. Its AAC-LC core is, at half the stream's rate, and
  the conversion reports a loss: nothing above a quarter of the stated
  rate, and a v2 stream is mono. Band replication is recognised whether
  the setup says so (explicit, hierarchical or backward compatible) or
  only the stream's fill elements do (implicit).
- Refused by name: the Main, SSR and LTP profiles, the error resilient
  and low delay types, xHE-AAC (USAC), frames of 960 samples. Coupling
  channels are read and left out, with a loss.

## Accuracy

Against ffmpeg 8.1.3's decoder (`scripts/aac-compare.sh`, on the
fixtures `scripts/gen-aac-fixtures.sh` makes with ffmpeg's encoder and
libfdk_aac at 16 to 48 kHz, mono to 5.1, 24 to 320 kb/s): every
channel's largest difference is 0.004 to 0.010 of a 16-bit step (7e-8
to 3e-7 of full scale) and the signal to difference ratio 135 to 138
dB: both decoders compute in single precision, and they differ in the
order of their sums alone. Rounded to 16 bits, no sample is more than
one step from ffmpeg's (`tests/aac_suite.rs`).

The fixtures use short windows, TNS, mid/side and intensity stereo and
PNS (counted while measuring); none uses pulse data, which neither
encoder writes, so that path is held to the standard's text only.

One difference is on purpose. In a band of noise that a pair codes as
mid and side, the standard (4.6.13.3) has both channels take the same
noise; ffmpeg draws new noise for the second channel (FAAD2 and
libfdk_aac follow the standard). libfdk_aac writes such bands, and in
`fdk-96-44-stereo` the second channel's noise differs from ffmpeg's
there (24.9 dB). With that one rule taken out the file matches like the
rest (135.9 dB); the noise generator advances as ffmpeg's does, so the
bands after it are the same.

## Notes

- The Huffman codebooks, scale factor bands and TNS limits are
  generated from FFmpeg's copies of the standard's tables
  (`scripts/gen-aac-tables.py` writes `src/io/aac/tables.rs`).
- Output is 16-bit, rounded half to even and clipped at full scale (a
  clipped sample is counted in a warning), as ffmpeg's conversion to
  16 bits is. `Decoder::decode` gives planar floats for a caller that
  wants them.
- An ADTS stream does not say how long it is or how much priming it
  has, so its first 1024 samples (the filterbank's delay) are given, as
  ffmpeg gives them.

## Speed

`DOCS/benchmarks/aac-wav.md`.
