# Subtitles

Cues of timed text, as files (`.srt`, `.vtt`, and `.ass`/`.ssa` read) and
as tracks of a video (MP4, MOV, WebM, Matroska). `src/io/subtitle` reads
and writes the files and the packets Matroska and WebM hold;
`src/io/isobmff/text.rs` the samples of MP4 and QuickTime;
`src/converters/subtitles.rs` joins them.

## The command line

    sublime convert talk.srt talk.vtt
    sublime convert film.mkv film.srt                  # the first text track
    sublime convert film.mkv film.vtt --subtitle-track 2
    sublime convert film.mp4 out.mp4 --subtitles film.en.srt,default --subtitles film.pt-BR.vtt,name=Português
    sublime convert clip.webm clip.mp4                 # its subtitles go with it

`--subtitles <file>` puts a file in as a track of an MP4, MOV, MKV or
WebM, whatever video file it is copied from, once for each file. What is
said of the track follows the path, each after a comma: `language=` (a
code or a tag), `name=`, `default` (shown unasked), `forced` (shown with
subtitles off). Without `language=`, the part of the file's name before
its extension gives it when it is a language (`film.en.srt`,
`film.en.forced.srt`). The times are the source's: a cut (`--start`)
cuts them too. With `--no-subtitles` the source's own tracks are left out
and the files take their place. A comma that nothing known follows belongs to the path.

## The model

`io::subtitle::Cue`: a start and an end in microseconds, WebVTT's
identifier and settings, and runs of text, each bold, italic, underlined,
coloured or none of it. That is what every format here says alike; the
rest is counted by kind (`Lost`) and said in one sentence a kind,
however many cues lose it.

| | bold, italic, underline | colour | position | identifier | speaker, classes, karaoke, fonts |
|---|---|---|---|---|---|
| SubRip | yes | yes (`<font color>`) | dropped (`{\an8}`, `X1:`) | - | dropped |
| WebVTT | yes | its eight by class (`<c.yellow>`), others as `<c.colorRRGGBB>`, which players show only with a style sheet | yes, as settings | yes | dropped |
| `tx3g` (MP4, MOV) | yes | yes | dropped | - | dropped |
| SubStation Alpha (read) | yes, from tags and styles | yes, but white, which is none | dropped | - | dropped; drawings too |

A track or file into its own format keeps more than that: SubRip out of
Matroska into `.srt`, or a `.srt` into Matroska, is its text as it stands.

### SubStation Alpha

Read as libass reads it, which mpv, VLC and ffmpeg show scripts with. A line
looks as its style says (`Style:`; the last of two of one name, `Default`
where the name is unknown), then as its override tags turn it:

| Tag | Read as |
|---|---|
| `\b1`, `\b0`, `\b700` | bold on, off, or a weight: bold from 600 |
| `\i1`, `\i0`, `\u1`, `\u0` | italic, underline on and off |
| `\c&HBBGGRR&`, `\1c` | the colour of the text; the outline's and shadow's are dropped |
| each of them without a value | as the style has it |
| `\r`, `\rName` | the line's own style again, or the one named |
| `\t(...)` | an animation, dropped with the tags in it |

The style's bold, italic, underline and colour are kept, not the tags'
alone: scripts say who speaks, what is thought and what is sung with a style,
and players show it so. White is what players draw subtitles in and is left
unsaid, in a style or a tag, so that a plain script stays plain text; any
other colour is written, a dark one too, though a player that draws black
outlines shows black text badly. Drawings (`\p1`) are a loss of their own.
From a container the styles are those of the track's private data. In a file,
styles that come after the lines that name them are not applied (a loss).
4,096 styles are held.

## What each container holds

| Container | Subtitles written | As |
|---|---|---|
| MP4 | `tx3g` (3GPP timed text; ffmpeg's `mov_text`); `wvtt` when `createMuxer` is asked for it | samples end to end |
| MOV | `tx3g` | the same |
| Matroska | `S_TEXT/UTF8` (SubRip), `S_TEXT/WEBVTT`; `S_TEXT/ASS` copied | a block a cue |
| WebM | `D_WEBVTT/SUBTITLES` | a block a cue, identifier and settings in it |

Read beside those: QuickTime's own `text` (its text alone) and
`D_WEBVTT/CAPTIONS` and `/DESCRIPTIONS`. Not text, and so refused by any
other container and by `.srt` and `.vtt`: PGS, VobSub and DVB pictures,
CEA-608 captions, TTML (`stpp`).

A stream copy converts between them: into MP4 and MOV everything becomes
`tx3g`, the one form their players show; into WebM, WebVTT; out of MP4
into Matroska, SubRip. The other tracks are copied bit for bit as ever.

### MP4: samples, gaps, overlaps

A text track shows one sample at a time, end to end. So a gap between cues
is a sample of no text (`tx3g`) or a `vtte` box (`wvtt`), a track whose
first cue is late starts with an empty edit, and cues shown at once share
the samples of the time they share. In `tx3g` that joins their text, one
above the other (a loss: read back, they are the pieces); in `wvtt` each
is a box of its own and says which cue it is of (`vsid`), so that
`SampleReader` puts it together again. `CueLane` does this as cues come,
in order of their start, and lets a sample go once no cue still to come
can change it: the last cue given waits for the next or for the end.
Times are milliseconds.

The entry is white text, centred, a twentieth of the picture's height, in
a box over its lowest 15%, which is where QuickTime sets it. The name is
in the track's `udta` (`name`) and its handler, a language tag of more than
three letters in `elng`, `default` is the track being enabled, `forced`
the entry's display flags and, in MP4, a `kind` box with DASH's role.

### Matroska's WebVTT

`S_TEXT/WEBVTT` keeps a cue's settings and identifier beside its block
(BlockAdditions), and the file's header with its style sheets in
CodecPrivate; WebM keeps the first two in the block and has no place for
the header (a loss). The stream model's packet is WebM's form.

## Files

SubRip is read as players read it: with or without numbers and empty
lines, a dot for a comma, no hours, any line ends, UTF-8, UTF-16 with its
mark, and Windows-1252 for a line that is not UTF-8 (a warning). A cue runs
to the next line of times. SubRip cannot write a `<` that is text: where
one would read as a tag, which players drop unknown or not, a word joiner
(U+2060, nothing to see) goes after it, is reported, and is taken out when
read here. An empty line inside a cue is written as a no-break space.
WebVTT files keep settings and identifiers; comments are dropped, and
style sheets and regions kept into Matroska alone. Cues that end before
they start or say nothing are left out and counted.

Bounds: a cue or a line of 1 MiB (`CUE_BYTES`); 256 MB of cues held for a
video (`limits::SUBTITLES_HELD`); 32 cues at once in an MP4 sample, and 64
MB of text written again for cues shown at once
(`limits::SUBTITLES_REPEATED`), past which the earlier ones end where the
next starts, as a loss. Tags may nest to any depth: they are counted, not
followed. Files are converted a cue at a time.

## In players

Files from `createMuxer` (`wasm/subtitles.mjs` with
`SUBLIME_MEDIA_DUMP`), checked on Linux on 2026-12-23:

| | MP4 `tx3g` | MP4 `tx3g`, fragmented | MP4 `wvtt` | MOV `tx3g` | WebM WebVTT | MKV SubRip | MKV WebVTT |
|---|---|---|---|---|---|---|---|
| ffmpeg, ffprobe 8 | yes | yes | no (a data stream) | yes | yes | yes | no (codec unknown) |
| mpv (Haruna 1.9.1's) | yes | listed, nothing shown; the same of ffmpeg's own | no | yes | yes | yes | yes |
| Chrome 158, `<video>` | plays, no `textTracks` | same | same | same | same | same | same |
| Firefox 162, `<video>` | plays, no `textTracks` | same | same | same | same | same | same |

Neither browser shows or exposes a track inside a file, of any of these
kinds. On a page subtitles are a file beside the video: `<track
kind="subtitles" src="film.vtt">` with the `.vtt` that `convert` takes
out, which both show. **Burned-in captions remain the only way** where a
bare file has to show them in a browser, or where a site or an app that
takes the file ignores its tracks; and where they must look a certain way
(fonts, positions, animation), since players set `tx3g` and SubRip as they
like. Not tried, for want of them here: VLC, QuickTime Player, iOS,
Android, Windows, televisions, and the sites that take uploads.

## Not done

- A subtitle file into a video from the browser's `convert` and `remux`:
  `createMuxer` with `copySamples` does it there.
- Writing SubStation Alpha; TTML, SBV and LRC.
- QuickTime `text` in MacRoman is read as Windows-1252.
- Regions, vertical text and positions in `tx3g` (its `tbox`).
- A video longer than its sound and pictures: a cue past their end makes
  the file as long as the cue.
