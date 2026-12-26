# MP3

MPEG audio Layer III: ISO/IEC 11172-3 (MPEG-1: 32, 44.1 and 48 kHz),
13818-3 (MPEG-2: half those rates) and the unofficial "2.5" (a quarter).
A stream is frames, each four bytes of header, side information, and
main data that may begin in the frames before it (the bit reservoir). A
frame holds two granules (one below MPEG-1) of 576 lines a channel:
scalefactors, then the lines in Huffman codes. A file may wrap the
stream in tags: ID3v2 before it, APEv2 and ID3v1 after it. Sublime reads
and writes it with its own decoder and encoder (`src/io/mp3`).

## Status

- `mp3` to `wav`, `aiff` and `flac`: shipped, a frame at a time.
- `wav`, `aiff` and `flac` to `mp3`: shipped, with `--quality` (variable
  bitrate), `--bitrate` (constant) and `--effort`. Measured against LAME:
  `DOCS/benchmarks/wav-mp3.md` (decoding: `mp3-wav.md`).
- MP3 copied, not decoded, out of a container (`src/converters/mp3_copy.rs`,
  with the audio and media families): "Copied out of a container", below.
- `mp3` into `mkv`, `mp4` and `mov`, and into `m4a` with `--codec copy`:
  copied, not decoded (`src/converters/sound_copy.rs`, the same
  families): "Copied into a container", below.

Oracles for the decoder (`tests/mp3_suite.rs`):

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

Oracles for the encoder (`tests/mp3_write.rs`, `wasm/smoke.mjs`,
`wasm/agree.mjs`): what it writes at every kind of setting is read back
by our decoder, by `lame --decode` and by ffmpeg (where installed) as
exactly as many samples as went in; tags and pictures cross; the three
WebAssembly modules, one of them threaded, write the same bytes. The
sound itself is judged by the benchmark, not by a test.

## Quality and bitrate

`--quality` is Sublime's own scale, 1 to 100 with 100 the best, as for
every lossy format. For MP3 it sets a variable bitrate at the level LAME
calls `-V n`, where `n = (100 - quality) / 10` (any quality between two
rows lies between their levels):

| `--quality` | LAME's level | About, on music (kbps) | Cutoff (kHz) |
|---|---|---|---|
| 100 | `-V0` | 240 | 19.5 |
| 90 | `-V1` | 205 | 19.0 |
| 80 (the default) | `-V2` | 175 | 18.5 |
| 70 | `-V3` | 155 | 18.0 |
| 60 | `-V4` | 135 | 17.5 |
| 50 | `-V5` | 115 | 16.5 |
| 40 | `-V6` | 95 | 15.5 |
| 30 | `-V7` | 75 | 14.5 |
| 20 | `-V8` | 60 | 12.5 |
| 10 | `-V9` | 40 | 10.5 |

The bitrates are what the levels came to over the benchmark's thirteen
recordings at 100, 80 and 50 (where LAME's `-V0`, `-V2` and `-V5` came
to the same within 1%; LAME's own documentation says 245, 190 and 130
for typical music) and on shorter excerpts at 30 and 10; the rows
between are read off the line. Quiet or simple material takes less,
dense material more.
`--bitrate` asks for a constant rate instead and the quality is then
not used: 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256 or
320 kbps at 32, 44.1 and 48 kHz; 8, 16, 24, 32, 40, 48, 56, 64, 80, 96,
112, 128, 144 or 160 at the lower rates.

## Copied into a container

An `.mp3` file into Matroska, MP4 or QuickTime is its frames byte for byte
(`tests/sound_copy.rs`), a packet each. The description frame is not one of
them: what it says is said the container's way.

- **Gapless.** The samples its `delay` (and the decoder's 529) and `padding`
  have a player leave out become an MP4's edit list, counted in samples, or
  Matroska's CodecDelay and DiscardPadding (over as many of the last frames
  as the padding is long: up to seven at the lower rates). A file that
  states none has none cut. A file that ends before its stated length has
  nothing cut from the end; one with more frames than it states (files
  joined) keeps them all, with a warning.
- **Tags** and pictures (ID3v2, ID3v1 and APE) become the container's.
  QuickTime has no place for cover art nor for a tag without an atom of its
  own: a loss.
- **`--start` and `--end`** keep whole frames, with those before the start
  that decoding it needs, and the container's edges have a player play the
  exact stretch: a container can leave out any number of samples, so no cut
  plays early.
- **Damage**: bytes between the frames and a last frame cut short are left
  out, a loss each.
- **Declined**: free format, which FFmpeg's decoder does not take from a
  container. It is decoded and held as FLAC, which is said as a loss.

FFmpeg decodes the Matroska file to what it decodes the `.mp3` to, bit for
bit. Out of MP4 and MOV it plays the last frame to its end, past where the
edit list stops, as it does with the files it writes itself; our decoder
stops at the list.

**Into `m4a`** the default stays AAC, encoded. ISO/IEC 14496-3 lets an MP4
describe MP3 (object type 0x6B, 0x69 below 32 kHz), but what plays `.m4a`
expects AAC or Apple Lossless there. We found no statement of Apple's that
its players take MP3 in one, only scattered reports of MP3 in MP4 silent on
iPhones, and have not tried it on Apple's devices. `--codec copy` copies
the frames for whoever knows their player takes them; the browser's
`remux`, which never encodes, copies them too.

## Copied out of a container

The MP3 track of an MP4, MOV, M4A, 3GP, Matroska or MPEG-TS file (and of a
file named WebM that has one) into `.mp3` is its frames byte for byte
(`tests/mp3_copy.rs`). What goes before them is made:

- **Tags** go into an ID3v2 tag, unless `--strip-metadata`.
- **The description frame** (below) states the frame and byte counts, a
  seek table, and the container's gapless information: an MP4's edit list,
  or Matroska's CodecDelay and last DiscardPadding. `delay` is the samples
  cut from the start less the decoder's 529, `padding` those cut from the
  end plus 529. The field holds 4095, so a cut of 529 to 4624 samples at
  the start and up to 3566 at the end can be stated. A shorter one at the
  start, or one at the end with none at the start, cannot, and is a loss.
  A file that states none (every transport stream) gets a description
  without LAME's extension, so that nothing is cut. An edit list that
  starts further into the track than 4624 samples leaves whole frames out.
- A description frame the container itself holds as its first packet is
  copied as the silent frame the container's players play it as.

`--start` and `--end` keep whole frames, with a warning that gives the times
they span, and have the description cut to the exact stretch: a player that
reads it plays the container's own samples over the stretch, bit for bit.
Before the start go the frames its decoding needs: the granule before it,
whose filters it overlaps, and as many as hold that granule's data (up to
511 bytes back). At low bitrates that is more than 4624 samples (48 kb/s of
stereo: five frames), and the copy then plays up to a few frames early,
which it says.

Declined, and so decoded and encoded, with the reason as a loss: a track of
another codec; one that changes sample rate or MPEG version on the way (an
MP3 file's readers take one); a free-format one whose frames are not of one
length, which is how a reader finds them (one that is even is copied, its
description of the same length). Layer I and II are refused by name, as they
are not decoded either. A variable bitrate, and mono and stereo frames
mixed, are copied.

Damage: bytes that are no frame are left out, as is a frame whose header
belongs to no such stream; a frame cut short is filled out with zeros, so
that the next one is found. Each is a loss. `--quality`, `--bitrate` and
`--effort` do nothing to a copy (a warning): to make a smaller file, go by
WAV.

The file is read twice, first to count and choose the frames, so that a
stream is declined before anything is written and a pipe gets a finished
description.

## The description frame and gapless playback

An MP3 stream cannot say where its audio starts and ends: the encoder's
filters put 528 samples of their own before the first sample, a decoder's
another 529, and the last frame is filled out with silence. The fix
everyone reads is LAME's: a first, silent frame holding `Xing` (or `Info`
at a constant rate) with the frame and byte counts and a seek table, and
after them LAME's 36-byte extension, whose fields include the encoder's
delay and the padding at the end. A decoder that reads them cuts both
and plays exactly the samples that were encoded. This is the LAME info
frame's format, and ours is laid out as LAME's is.

The extension begins with nine bytes naming the encoder. ffmpeg (and so
Chrome and Firefox, which decode MP3 with it) honours the delay and
padding only when that name starts with `LAME`, `Lavf` or `Lavc`; with
any other name the file plays with silence at its start and runs long.
So ours reads `LAMESubl1`: `LAME` is the marker those decoders look for,
and `Subl` (with a revision digit) says that Sublime, not LAME, wrote
the file. A tool that prints the field shows it whole.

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

How it is fast (`DOCS/benchmarks/mp3-wav.md`, and
`DOCS/benchmarks/mp3-decode-limits.md` for how fast it could be):

- **Huffman codes** are read from a word of the bits ahead, refilled
  from memory only when fewer bits are left than a pair can take; a
  table entry holds the pair, its code's length and the length with
  the signs, so the next code is found before this one's signs are
  read; signs are put on without a branch.
- **The long inverse transform** (a cosine transform of type IV, 18
  points) is a 9-point complex FFT (three of three points, then three
  across them) between two turns, run on rows across the subbands
  (each line of every subband side by side), so that every step runs
  over four subbands or more at once.
- **The synthesis filter's matrixing** runs on 36 steps at once, a
  granule of each channel or both granules of one: the 32-point
  cosine transform by halving down to 8 points, then the 8 points'
  last three halvings with every value held at once. The window keeps
  33 of each step's 64 values (the others are those negated or
  mirrored) and sums outputs `j` and `32 - j` from the same two.
- **Several frames at once.** On the command line (and in the threaded
  module) a file is decoded in stretches of 64 frames on every core,
  and written in order while the next stretches decode. A decoder that
  starts in the middle is given the data of the frames before (the
  reservoir, without decoding) and decodes the last granule before its
  first frame, dropping its samples: the overlap and the filter's 16
  steps are then what a decoder from the start holds, so the samples
  are the same to the bit (`io::mp3::reader`'s tests cut every fixture
  into stretches of 2, 3 and 5). A stream that changes its channels,
  version or rate is decoded in order from there.

The output is what a decoder that kept each stage as the standard
writes it gives, but for rounding (the inverse transform's FFT): on the
benchmark's song 0.035 of a 16-bit step from 1.5.0's, no sample more
than one step apart, and as close to ffmpeg's and mpg123's as before.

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

## The encoder

Three steps (`encoder.rs`):

1. **The front**, in order: the analysis filter (32 subbands), a look
   for attacks (the energy above 1.4 kHz in stretches of 2 ms: ten times
   any of the six before is an attack), and each granule's block type,
   decided one granule late: an attack makes its block short (three
   transforms of a third the length, so the noise cannot spread back
   before the attack), the long block before it a start block, the one
   after a stop block. A granule's own block has all but faded two thirds
   of the way through it, so an attack in the last third makes the next
   block short instead, and one just before that both. Both channels take
   the same type.
2. **Analysis**, a frame at a time and each frame on its own
   (`analyse`): the lapped transform (576 lines a granule), the
   psychoacoustic model (`psycho.rs`), the choice between left/right
   and mid/side for the frame (whichever the model reckons cheaper;
   mid/side's noise limits are tied to what the quieter of left and
   right allows), and quantisation of every granule so that each band's
   noise is just what the model allows (`quantize.rs`).
3. **The back**, in order: the bit reservoir. At a variable rate each
   frame takes the smallest bitrate that holds what its granules need,
   less what the frames before left over. At a constant rate each frame
   is rationed: one that needs more than frames usually do gets more,
   from the reservoir, which is steered to three fifths full so that
   there is something to draw on; the global gain of each granule is
   moved until it fits (finer too, when bits are to spare). A short block
   is given a quarter of what the reservoir can spare besides, and is not rationed by its
   gain, which would take whole bands of a burst of noise out before the
   few high lines of the music around it: the noise of all its bands is
   raised together, but where a band is loudest no further than 9 dB
   under it, or what the model allows (`fit_attack`). Then side information and Huffman codes.

The psychoacoustic model is our own, from the textbook parts: a 1024
point transform under each granule (256 for a short block's three), the
energy in partitions a third of a Bark wide, each partition a masker
whose energy is lowered by the ratio a masker of its kind needs (6 dB
for noise, 18 dB for a tone, up to 25 for a low tone; how tonal a
partition is comes from how peaked the spectrum is around it, and
everything under 400 Hz is taken as tonal), Schroeder's spreading
function, a limit on how fast the threshold may rise from one granule
to the next, and the threshold in quiet. A level (LAME's `-V` scale,
from `--quality`) adds to every ratio, lowers the threshold in quiet at
the best levels, and sets the cutoff (19.5 kHz at level 0, 18.5 at 2,
16.5 at 5). The numbers were set against LAME on real music with the
benchmark's score, except the tone ratios, which the score does not
see and which follow the standard's model.

Quantisation: for each band the coarsest step whose noise is within
what is allowed, from a closed form (the noise of a uniform quantiser on
the 3/4 power) corrected by measuring; then the global gain,
scalefactors, scale and preflag that give every band a step no coarser,
choosing the combination that wastes the fewest bits; then the Huffman
tables, and (above `--effort fast`) a search of every division of the
big values into three regions. `--effort fast` skips that search and
most of the measuring; `max` is `balanced` for now.

Threads: step 2 runs on as many threads as `crate::threads` allows, a
batch of frames at a time; steps 1 and 3 are in order on the calling
thread. Nothing in step 2 depends on another frame, so the bytes are the
same on one thread and on many (checked natively and between the three
WebAssembly modules).

The file: an ID3v2.3 tag when there are tags or pictures (`io::id3`),
then the description frame (`Xing` at a variable rate, `Info` at a
constant one: frame and byte counts, a seek table of 100 points, and
LAME's extension with the encoder's delay of 528 samples and the padding
at the end), then the frames. The description is written first with the
counts absent and amended at the end when the output can be rewound; a
pipe keeps the first form, with which a decoder cuts the start and not
the end. The extension's name field reads `LAMESubl1`: ffmpeg (and so
browsers) and others only believe the delays when the name starts with
`LAME`, `Lavf` or `Lavc`; the rest of the field says whose it is.

## Not done

- Layer I and Layer II are refused, by name.
- MPEG-2's intensity stereo is read by code written from the standard
  that no stream at hand exercises (no encoder we have writes it);
  MPEG-1's is covered by the conformance streams. The encoder writes
  neither.
- The decoder's output is 16-bit, rounded, clipped at full scale
  (clipped samples are counted in a warning). No dither, no float output.
- A stream that changes between mono and stereo is given the channels of
  its first frame throughout; frames of another sample rate or standard
  than the first are passed over as what is not audio.
- ID3v1 and APE tags are read only from a file, not from a stream read
  once; Lyrics3 is passed over.
- The encoder: no resampling and no mixing down (the hub has neither),
  so 96 kHz or 5.1 input is refused, and a low bitrate keeps the input's
  sample rate where LAME would halve it; no average bitrate mode; no
  mixed blocks, no intensity stereo, no scalefactor sharing between
  granules (`scfsi`), no free format; `--effort max` does no more than
  `balanced`; ReplayGain fields are left empty; tags are ID3v2.3 only
  (no ID3v1 at the end).
- Against LAME on the benchmark's score we are level at `-V5`, behind
  at `-V2`, `-V0` and at constant rates, and we have run no listening
  test: see `DOCS/benchmarks/wav-mp3.md` for the numbers and for what
  the score cannot tell.
