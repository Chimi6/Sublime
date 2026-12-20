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
Sublime decodes it with its own decoder (`src/io/aac`) and encodes
AAC-LC with its own encoder (`src/io/aacenc`).

## Status

- `aac` (ADTS) to `wav`, `aiff`, `flac` and `mp3`: shipped. An ID3 tag
  before the frames is kept; bytes between frames are passed over with a
  warning; a damaged frame is silence, with a warning.
- `m4a` (AAC, ALAC, FLAC or MP3 tracks) to `wav`, `aiff`, `flac` and
  `mp3`: shipped (`src/converters/m4a.rs`, with the audio and media
  families). The edit list says which samples play: the encoder's
  priming is cut at the start and its padding at the end (ffmpeg cuts
  the first and keeps the second).
- `wav`, `aiff`, `flac`, `mp3` and `aac` to `aac` and `m4a`, and the
  sound of Ogg, Opus, Matroska and WebM files to `aac` (to `m4a` when it
  is Vorbis alone): shipped, our own AAC-LC encoder (Encoding, below).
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

## Encoding

`src/io/aacenc` writes AAC-LC: `Encoder` turns samples into raw data
blocks, `AdtsWriter` writes them as an ADTS stream (`.aac`, an ID3 tag
first when there are tags) and `M4aWriter` (audio and media families)
as an M4A file through the MP4 muxer. In the browser,
`encodeAudio(pcm, spec, "m4a" | "aac", { quality | bitrate, effort })`;
on the command line any audio format (and the sound of Ogg, Opus,
Matroska and WebM files, for `.aac`) converts to `m4a` and `aac`.

What it does, a block of 1024 samples a channel at a time
(`encoder.rs` has the details):

- **Block switching.** The samples, high-passed, are cut into
  stretches of 128; one with six times the energy of the three before
  it is an attack, and its block is eight short windows, grouped so that
  the attack's window is alone. Decided a block ahead, for the start
  block before. Sine windows only (the Kaiser shape measured no better).
- **Transform and psychoacoustic model.** The MDCT through a complex FFT
  of a quarter of its length. The model works on its lines, as the 3GPP
  reference model does: band energies spread 15 dB a Bark upward and 30
  downward, a signal-to-mask ratio between noise's 5.5 dB and a tone's
  14.5 dB plus the band's Bark (by the flatness of the band's lines), a
  pre-echo limit (no more than four times the last block's threshold),
  the threshold in quiet (at a loud level), and a tilt that gives the
  bands narrow in lines for their Bark (the low ones) less noise.
- **Mid and side**, band by band, when the perceptual entropy says it
  needs fewer bits; for all bands at once (no mask bits) when that is
  cheaper still.
- **Quantisation and rate control.** One level (decibels over the
  model's thresholds) for the whole frame. Each band's scale factor is
  estimated from its allowed noise (and how far off the estimate was
  last time), then stepped until the noise is allowed; the factors are
  smoothed by a cheapest path through each and the nine under it
  (finer: the noise stays allowed), weighing the bits of their
  differences against the lines' (`smooth_factors`). Codebooks and
  sections: a trellis over every codebook for the fewest bits, section
  headers counted. A quality sets the level (a variable rate); a
  bitrate has it searched for, frame by frame: probes along the line
  through the last two, starting from where the last frame ended.
- **Bit reservoir.** A constant rate's frame gets the mean, more when
  its perceptual entropy is above the running mean, and a share of the
  reservoir over half its capacity; what overflows is written as fill
  elements, so the stream is the rate asked for.
- **Not used:** TNS, PNS, intensity stereo, pulses, the Kaiser window,
  more than one thread. 4 and 7 channels and more than 6 are refused
  (they need a program configuration element); so are rates the
  standard has no index for.

The priming is one frame (1024 samples): an M4A file's edit list
starts after it and ends at the last sample, in a movie timescale that
is the sampling rate (exact to the sample); the esds box holds the
two-byte AudioSpecificConfig. ffmpeg cuts the priming and keeps the
padding; our reader cuts both.

Quality and speed against ffmpeg's encoder and libfdk_aac:
`DOCS/benchmarks/wav-aac.md`.

## Speed

`DOCS/benchmarks/aac-wav.md` (decoding), `DOCS/benchmarks/wav-aac.md`
(encoding).
