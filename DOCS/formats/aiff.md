# AIFF and AIFF-C

Apple's interchange file: a `FORM` of type `AIFF` (or `AIFC`, the
variant that names a compression) holding chunks with big-endian
32-bit sizes. `COMM` describes the samples, with the sample rate as an
80-bit extended float, and `SSND` holds them, big-endian. Sublime
reads both into the audio hub and writes them from it (`src/io/aiff`),
a block of frames at a time.

## Status

- `aiff` to and from `wav` and `flac`: shipped. The format id is `aiff`
  for both variants (extensions `aiff`, `aif`, `aifc`).

Oracles (`tests/audio_suite.rs`, fixtures in `tests/fixtures/aiff` made
by sox and ffmpeg): 11 files decode to the samples the tool that made
them decodes, read as a file and as a stream; each survives a trip
through every format; none panics when damaged.

## What the reader takes

- Big-endian integer PCM of 1 to 32 bits (`NONE`, `twos`, `in24`,
  `in32`), little-endian `sowt`, unsigned 8-bit `raw `, and floats
  `fl32`/`FL32` and `fl64`/`FL64`.
- The 80-bit sample rate. A rate that is not whole (the old Macintosh
  22254.5454 Hz) is rounded, reported as a loss.
- Tags: the text chunks (`NAME` title, `AUTH` artist, `(c) ` copyright,
  `ANNO` comment, which may repeat) and an `ID3 ` chunk; the ID3 tag's
  fields win where both give one.
- A sound chunk before the common chunk, or tags after the samples:
  found in a file (it is walked whole first); in a stream the first is
  an error and the second a reported loss.
- A common chunk that declares more frames than the file holds keeps
  the frames that are there, with a warning.

## What the writer does

- A plain `AIFF` for integers, big-endian; `AIFC` with `fl32` or `fl64`
  for floats.
- The text chunks for the four fields they name, and, when anything is
  left over, an `ID3 ` chunk holding everything.
- Sizes are 32 bits and there is no wider form: audio past 4 GiB is
  refused.
- A stream of unknown length (a FLAC that did not state one, a decoded
  Ogg or Opus file) is written as it arrives when the output can be
  rewound (a file, the module's buffer), with sizes for no samples that
  are amended at the end, so the file is byte for byte the one a stream
  of known length gives. To a pipe it is held until it ends, within the
  hub's 2 GiB budget: AIFF has no way to say a size is unknown.

## Not done

- A speaker layout: AIFF has no field for one. A layout that says more
  than the channel count is dropped, reported as a loss.
- Compressed AIFF-C (`ulaw`, `alaw`, `ima4`, the N64's `VAPC`):
  refused by name.
- `MARK`, `INST`, `COMT`, `APPL` chunks: dropped with a warning.
- Text that is not UTF-8 is read as Latin-1, not MacRoman.
