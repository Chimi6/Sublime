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
- `wav`, `aiff`, `flac` and `mp3` to `aac` and `m4a`, and the sound of
  Ogg, Opus and WebM files (and of the containers below when it is not
  AAC) to `aac` (to `m4a` when it is Vorbis alone): shipped, our own
  AAC-LC encoder (Encoding, below).
- AAC copied, not decoded (`src/converters/aac_copy.rs`,
  `src/io/aac/adts.rs`), with the audio and media families: the AAC
  track of an MP4, MOV, 3GP, M4A, Matroska or MPEG-TS file into `aac`
  is its access units byte for byte, each behind an ADTS header made
  from the AudioSpecificConfig (the object type less one, the rate's
  index, the channel configuration; HE-AAC v1 and v2 by their LC core
  and its rate, the band replication left to the stream to signal, as
  ffmpeg writes it; no checksum; buffer fullness 0x7FF). A setup of
  channel configuration 0 has its program configuration put at the
  start of the first frame's raw data block, ahead of the access unit,
  unless the unit already starts with one (ffmpeg's way; our ADTS
  reader takes the arrangement from there). A setup an ADTS header
  cannot state (an object type past LTP, a rate of its own, 960-sample
  frames) is decoded and encoded instead, with a loss saying why. The
  source's edit list cannot be said in ADTS: its priming and padding
  are played, and said as a loss. `--start` and `--end` keep whole
  frames, from the one before the frame the start falls in (which the
  first frame asked for overlaps) to the one the end falls in, with a
  warning giving the times kept; a stream with noise substitution
  decodes its noise differently from a cut on. `--audio-track` and
  `--strip-metadata` as for decoding; tags go into an ID3 tag. Byte for
  byte what `ffmpeg -c:a copy -f adts` writes from MP4, M4A and
  Matroska; out of MPEG-TS the payloads are the same and the headers
  ours (the source's buffer fullness is not kept). The planner ends a
  plan with this copy: nothing decodes the ADTS stream after it.
- `aac` to `m4a` copies the frames' access units into the MP4 (the
  setup in the `esds` is the one the first frame settles: two bytes, a
  program configuration's, or HE-AAC stated outright); the stream does
  not say how much priming it has, so the file has no edit list (a
  warning) and plays the priming as the ADTS stream does. `aac -> m4a
  -> aac` gives back the same access units. A stream of frames of
  several raw data blocks is encoded instead.
- `aac` to `mkv`, `mp4` and `mov` copies them the same way
  (`src/converters/sound_copy.rs`, which `m4a` goes through too;
  `tests/sound_copy.rs`); a stream of frames of several raw data blocks
  is decoded and held as FLAC, a loss. Tags go into the container's.
  `--start` and `--end`, into all four, keep whole frames from the one
  before the start (six before with band replication, whose filters take
  that long to settle) and have the edit list or codec delay leave out
  what is over: the stretch to the sample. Noise substitution makes other
  noise from a cut on, and band replication may take its first frames to
  come to what the whole stream gives. Bytes that are no frame and a last
  frame cut short are left out, a loss each.
- AAC-LC: every tool of the profile (block switching, both window
  shapes, TNS, mid/side and intensity stereo, PNS, pulse data), one to
  eight channels in the numbered arrangements (1 to 7, 11, 12) or a
  program configuration's, every sampling rate of the standard.
- HE-AAC v1 (spectral band replication, 4.6.18) and v2 (with
  parametric stereo, subpart 8): decoded (`src/io/aac/sbr`,
  `src/io/aac/ps.rs`), at twice the core's rate; a v2 stream is stereo.
  Every tool: the header and both elements' data (the four frame
  classes, time and frequency coded envelopes and noise floors,
  coupled pairs, inverse filtering, added sinusoids), the 32-band QMF
  analysis and 64-band synthesis, the generator's patches and linear
  predictor, the adjustment (gains, the limiter and its boost, the
  smoothing, noise and sinusoids); parametric stereo's IID and ICC in
  both resolutions and the 10/20/34-band modes, its extension (IPD and
  OPD, applied as FFmpeg applies them), the hybrid filterbank in both
  configurations, the decorrelator (all-pass links, transient
  reduction) and both mixing methods.
- How a stream says it is HE-AAC: its setup does (explicit signalling:
  object type 5 or 29, hierarchical, or the backward compatible sync
  extension), or only its first frame does (implicit: an ADTS header
  always says AAC-LC at the core's rate, and so do many MP4 setups).
  The first frame is looked at before anything is described
  (`Config::settle`): band replication found there makes the stream
  HE-AAC; its parametric stereo makes a single channel two. Band
  replication that first appears later is left out, with a loss, as
  FFmpeg leaves it out. A packet source that settles a setup hands it
  on restated (`Config::explicit`, backward compatible signalling), so
  the decoder and the times agree. Band replication that keeps the
  core's rate (downsampled) is not decoded: the core is, with a loss.
- A single channel whose stream has no parametric stereo is mono.
  FFmpeg makes every single-channel HE-AAC stream stereo (two equal
  channels) unless its setup rules parametric stereo out; we do so
  only when the setup says the stream has it or its first frame does.
- Timing: band replication's delay is part of the decoder's. The output
  is FFmpeg's sample for sample: the first 2048 frames of an ADTS
  stream (the core's 1024 at twice the rate) are given, an M4A's edit
  list (counted at the output rate) cuts the priming, and the QMF banks'
  and the generator's lag (t_HFAdj, 6 slots ahead of the synthesis)
  are FFmpeg's. Parametric stereo's hybrid filter reads the six slots
  band replication holds ahead rather than delaying by them, as FFmpeg
  does (the standard's decoder would be 384 frames later).
- A seek keeps the last band replication header and the parametric
  stereo modes (a stream restates them only now and then), so the frame
  after a seek decodes as HE-AAC at once; six frames before it are
  decoded and dropped. The noise generator's place is not known after
  a seek: the replicated noise is another draw of the same spectrum.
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

### HE-AAC

Against ffmpeg 8.1.3's own decoder (`-c:a aac`, not libfdk_aac's) on
files libfdk_aac wrote (the only HE-AAC encoder at hand; ffmpeg's own
writes none): v1 mono and stereo and v2, at 32, 44.1 and 48 kHz, 24 to
64 kb/s, in ADTS (implicit signalling) and M4A (explicit). Before any
rounding (`scripts/aac-compare.sh`, ADTS), signal to difference:

| Input | Channels | dB | Largest difference (16-bit steps) |
|---|---|---|---|
| the fixtures (0.6 s: v1 stereo 44.1 kHz, v1 mono 32 kHz, v2 48 kHz) | every one | 132.7 to 133.5 | 0.008 to 0.012 |
| pink noise, v2 24 kb/s, 6 s | both | 132.2, 134.2 | 0.003 |
| pink and brown noise, v1 48 kb/s, 6 s | pink, brown | 133.3, 98.7 | 0.003, 0.45 |
| tones sweeping, clicks, noise, v1 stereo 48 kb/s at 32, 44.1, 48 kHz, 6 s | first, second | 130.4 to 132.1, 94.9 to 109.2 | 0.03 to 2.0 |
| the same, v1 mono 24 kb/s | one | 98.8 to 115.9 | 0.08 to 0.85 |
| the same, v2 24 kb/s | both | 84.2 to 99.8 | 0.9 to 6.4 |

Where nothing is ill-conditioned (below) a channel is FFmpeg's to
130 dB and more, as close as the AAC-LC core is: the order of
operations (but for the QMF banks' transforms, and the covariances and
energies, summed four at a time), the tables and the noise are FFmpeg's. Rounded to 16 bits
the 18 files of the matrix (the ADTS and M4A ones, by `sublime
convert`) are 85 to 106 dB from FFmpeg's, at most 1 to 4 steps apart;
the fixtures (`tests/aac_suite.rs`, `tests/m4a_suite.rs`) are held to
80 dB and 8 steps.

Since `perf/he-aac` (2026-12-22) the banks' FFTs are others and the
energies are summed four at a time, so samples round otherwise: against
the decoder before, 116 to 138 dB before rounding to 16 bits, and after
it 0.2 to 0.3% of the samples of ten minutes one step apart, none more.
Held to ffmpeg beside each other, on files made as the table's (pink and
brown noise; sweeps, clicks and noise at three rates, v1 stereo and
mono, v2), old and new are within 1.3 dB of each other on every channel,
as often nearer as further (133.3 and 133.4 on pink noise, 108.7 and
110.0 on the worst sweep). AAC-LC's output is the same to the bit.

What is left is one thing, and it is precision, not a different
reading. The high band's generator whitens each low band with a
two-tap linear predictor (4.6.18.6.2) found from the band's
covariances; for a strongly coloured or tonal band their determinant
is near zero and the predictor moves with the last bits of the QMF
analysis, which is ours by FFT and FFmpeg's by its MDCT. There, for a
run of frames, the replicated band (above the core's quarter rate) is
FFmpeg's to 75 to 90 dB rather than to 130: a test perturbing our own
analysis by 1e-12 moves our output in the same frames by as much. It
shows in the second channel of brown noise (98.7 dB over the file,
against 133.3 for the first, pink, channel) and in sweeping tones (84
to 116 dB); it is far below hearing.

A single channel's HE-AAC without parametric stereo is compared on its
one channel against the first of FFmpeg's two.

## Notes

- The Huffman codebooks, scale factor bands and TNS limits are
  generated from FFmpeg's copies of the standard's tables
  (`scripts/gen-aac-tables.py` writes `src/io/aac/tables.rs`); so are
  band replication's and parametric stereo's (`gen-aac-tables.py sbr`
  writes `src/io/aac/sbr/tables.rs`: the QMF window, the noise table,
  the start offsets, both sets of Huffman codes, counted out from the
  lengths FFmpeg lists in code order, the band maps and the
  dequantisation); what can be computed is (the QMF twiddles, the
  hybrid filters, the mixing matrices, the all-pass phases).
- The HE-AAC fixtures (`he-*`, `he2-*`: ADTS, M4A and the v2 stream in
  MPEG-TS) and their references come from `scripts/gen-aac-fixtures.sh
  he`, which leaves the rest alone.
- Output is 16-bit, rounded half to even and clipped at full scale (a
  clipped sample is counted in a warning), as ffmpeg's conversion to
  16 bits is. `Decoder::decode` gives planar floats for a caller that
  wants them.
- An ADTS stream does not say how long it is or how much priming it
  has, so its first 1024 samples (the filterbank's delay; 2048 at the
  output rate with band replication) are given, as
  ffmpeg gives them.

## Encoding

`src/io/aacenc` writes AAC-LC: `Encoder` turns samples into raw data
blocks, `AdtsWriter` writes them as an ADTS stream (`.aac`, an ID3 tag
first when there are tags) and `M4aWriter` (audio and media families)
as an M4A file through the MP4 muxer. In the browser,
`encodeAudio(pcm, spec, "m4a" | "aac", { quality | bitrate, effort })`;
on the command line any audio format (and the sound of Ogg, Opus,
Matroska and WebM files, for `.aac`) converts to `m4a` and `aac`, but
AAC itself, which is copied (Status, above).

What it does, a block of 1024 samples a channel at a time
(`encoder.rs` has the details):

- **Block switching.** The samples, high-passed, are cut into
  stretches of 128; one with six times the energy of the three before
  it is an attack, and its block is eight short windows. Decided a block
  ahead, for the start block before. That block's slope falls over the
  first half of the next one's first stretch, so an attack in that half
  makes both blocks short. Sine windows only (the Kaiser shape
  measured no better).
- **Grouping.** The short windows are grouped after the model has seen
  them, both channels of a pair at once, the way that takes fewest bits
  (`group_windows`): a group is coded as finely as its quietest window
  asks. Grouping by the attack's stretch alone, as 1.8 did, left the
  window beside it, which the attack reaches into, with the silence
  beyond; that group took the frame's bits, the level rose past the few
  decibels an attack stands over its own threshold, and the attack was
  written as nothing.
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
  through the last two, starting from where the last frame ended, and
  on past the effort's number of them while the frame has less than 80%
  of its bits. Where a short block is loudest its bands are held at
  about their threshold whatever the level (`allowed_noise`), until 20
  dB: nothing masks an attack.
- **Bit reservoir.** A constant rate's frame gets the mean, more when
  its perceptual entropy is above the running mean, and a tenth of what
  the reservoir holds over half its capacity; what overflows is written as fill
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
