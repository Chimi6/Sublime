# WAV

RIFF/WAVE: a `RIFF` form of type `WAVE` holding chunks, each a
four-character name, a little-endian 32-bit size, and a body padded to
an even length. `fmt ` describes the samples and `data` holds them;
everything else is optional. WAV is the audio hub's file form: what
every other audio format is measured against. Sublime reads it into
the hub and writes it from the hub (`src/io/wav`), a block of frames at
a time in both directions.

## Status

- `wav` to and from `aiff` and `flac`: shipped. WAV holds every sample
  format the hub has, the speaker layout, any tag and pictures, so
  writing it loses nothing; a pair's fidelity is the other side's and
  what the reader drops (below).

Oracles (`tests/audio_suite.rs`, fixtures in `tests/fixtures/wav` made
by `scripts/gen-audio-fixtures.sh` with sox, ffmpeg and flac): 18
files decode to the samples the tool that made them decodes
(`expected.txt`: an MD5 over the samples), read as a file and as a
stream; each survives a trip through WAV, AIFF and FLAC at every
effort; cut short anywhere or with bytes changed, none panics.

## What the reader takes

- Integer PCM of 1 to 32 bits in 1 to 4 bytes a sample (8-bit is
  unsigned, as WAV has it), and IEEE float of 32 and 64 bits.
- `WAVE_FORMAT_EXTENSIBLE`: the valid bits (20 in 24, 12 in 16) and the
  speaker mask. Samples reach the hub right-justified at their valid
  depth; a file with bits set below its valid depth has them dropped,
  reported as a loss.
- `RF64` and `BW64` with their `ds64` sizes, for files past 4 GiB.
- A `data` size of 0xFFFFFFFF (or 0 with no form size), as a writer to
  a pipe leaves it: the samples run to the end of the file.
- Tags: `LIST`/`INFO` (title `INAM`, artist `IART`, album `IPRD`, track
  `ITRK`, date `ICRD`, genre `IGNR`, comment `ICMT`, copyright `ICOP`,
  and eight more; an unknown identifier is kept under its own name) and
  an `id3 ` chunk (`src/io/id3.rs`: ID3v2.2 to 2.4, every text encoding,
  unsynchronisation, pictures). Where both give a field the ID3 tag's
  wins: INFO fields are often cut short.
- A file is walked whole before its samples are read, so tags stored
  after the samples (where most writers put them) arrive with the
  stream's shape. A stream cannot be walked: tags after its samples are
  dropped, reported as a loss.
- A file cut short keeps the audio that is there, with a warning. A
  stream that declared a length and ends early is an error.

## What the writer does

- A plain 16-byte `fmt ` for 8- and 16-bit PCM in one or two channels;
  the extensible form for more channels, other depths, or a speaker
  mask that is not the one the channel count implies; format 3 with a
  `fact` chunk for floats.
- `RF64` with a `ds64` chunk when the file passes 4 GiB, `RIFF`
  otherwise.
- Tags before the samples: an `INFO` list of the fields it has names
  for, and, when anything is left over (another field, a second value,
  a picture), an `id3 ` chunk holding everything.
- A stream of unknown length (a FLAC that did not state one, a decoded
  Ogg or Opus file) is written as it arrives, its sizes (`RIFF`, `data`,
  and `fact` for floats) written as unknown, `0xFFFFFFFF`, as ffmpeg
  writes a WAV to a pipe; readers (ours, ffmpeg, sox, libsndfile) take
  such a data chunk as running to the end of the file. When the output
  can be rewound (a file, the module's buffer: `Context::output_rewindable`)
  the sizes are amended at the end, so the file is byte for byte the
  one a stream of known length gives; to a pipe they stay unknown, the
  odd data chunk gets no padding byte, and a warning says so. A file of
  unknown length that passes 4 GiB keeps its sizes unknown too (the
  header has no room for the `ds64` chunk), with a warning.

## Not done

- Compressed WAV (ADPCM, A-law, mu-law, GSM, MPEG): refused by name.
- `bext`, `cue `, `smpl`, `iXML` and other chunks: dropped, each with a
  warning.
- INFO text that is not UTF-8 is read as Latin-1, not the Windows code
  page the file was written in.
