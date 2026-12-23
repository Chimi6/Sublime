# Windows Media Audio

A `.wma` file is ASF (Advanced Systems Format), Microsoft's container,
with one sound stream; `.asf` and `.wmv` files are the same container,
with video beside it. The sound is nearly always Windows Media Audio 1 or
2 (format tags 0x0160 and 0x0161): "Windows Media Audio 9" Standard still
writes version 2. The other codecs of the name (Professional, Lossless,
Voice) share nothing with them but the container.

Sublime reads the container with `src/io/asf` and decodes versions 1 and
2 with its own decoder (`src/io/wma`), behind `audio::decode`, so the
command line, `decodeAudio` and `probeAudio` give the same samples.
Nothing is written.

## Status

- `wma` (`.wma`, `.asf`, `.wmv`) to `wav`, `aiff`, `flac`, `mp3`, `aac`
  and `m4a`: shipped, 16-bit samples, tags and cover art kept, one audio
  track (`--audio-track`), `--start` and `--end`. `decodeAudio` gives the
  decoder's floats.
- Versions 1 and 2 whole: 8 to 48 kHz, mono and stereo, any bitrate, both
  kinds of envelope, noise coding, the bit reservoir, short blocks.
- Refused by name (`codec-unsupported`): Professional, Lossless and Voice
  (`wma`, the message says which), other codecs in ASF (`asf`), and
  protected files (`wma-drm`).
- In the `audio` family; ASF needs nothing of `media`. No stream copies:
  ASF is not among the containers `remux` and `openDemuxer` know.

## Sources

ASF: Microsoft's specification, revision 01.20.05. The codec was never
described; what is known of it is FFmpeg's decoder (`libavcodec/wmadec.c`,
`wma.c`, LGPL 2.1 or later), which was read for the behaviour and run for
the results. Our code is written anew. The codec's constants (prefix
codes, band widths, line spectral pairs) are the format's and the same in
every decoder: `scripts/gen-wma-tables.py` reads the numbers out of
FFmpeg's `wmadata.h` and writes them another way (`src/io/wma/tables.rs`;
`NOTICE`).

## The codec, as our decoder has it

- **A frame** is 512 samples up to 16 kHz, 1,024 up to 22.05 kHz (32 kHz
  in version 1), else 2,048: one block, or with short blocks several of
  128 samples and up. Each block states the length of the one after it; a
  packet's first whole frame starts with the length before and its own.
  Windows are sines, as long as the shorter of the two blocks.
- **A packet** is `nBlockAlign` bytes. Without the reservoir it is a
  frame. With it: a number that counts to 16, the count of frames that
  start in it, how many bits of the frame before it holds, those bits, the
  frames; the last runs on into the next packet. A count of 0 is the
  middle of a frame longer than a packet, and has no bit count. The number
  is held to: where one is missing, the frame that ran on is silence.
- **A block:** middle/side, which channels are coded, a gain in decibels,
  which high bands are noise and how loud, the envelope (a short block may
  keep the last), and the levels, each a prefix code for a run of zeros
  and a level, or an escape. A side channel has a code of its own.
- **What the bitrate decides.** The bits a sample (stereo's counted 1.6
  times) choose the codes and whether there is noise, and from where: at
  44.1 kHz under 0.61 bits, from 40% of the band. In single precision, so
  that a stream on the edge falls where its encoder put it.
- **Noise** is added to every coefficient of a stream that has it, and
  stands alone in the bands left out. It is a pseudo-random table read
  round and round. Ours is read by the frame's number, so a span decodes
  to the same bits as the whole file. FFmpeg's runs on only over coded
  channels: after a silent channel the two draw different noise of the
  same loudness, and neither is Microsoft's.

## Where we differ from FFmpeg, and why

Points 1 to 5 were put to the test on files Microsoft's encoder wrote;
with points 3 to 5 done FFmpeg's way in a copy of our decoder, the files
came out as FFmpeg's (Checked, below), so there are no others in them.

1. **The start.** FFmpeg drops two frames from the start, one too many:
   the first 2,048 samples (at 44.1 kHz) of a file its own encoder made
   are lost. We drop one (the first window's rise), and an impulse at
   sample 30,000 comes out at sample 30,000. In Microsoft's files too the
   packets' times are the count of frames less one.
2. **The end.** After the last packet FFmpeg gives the last block's
   overlap and, behind it, what was left in its buffer from the frame
   before. We give the overlap and silence, cut where the header says the
   sound ends when that falls in that frame.
3. **Version 1 without noise:** FFmpeg multiplies coefficient n by the
   envelope of n - 3 (the three it leaves out are not counted; its branch
   for noise counts them). Its encoder writes flat envelopes, so its own
   files do not show it. In a real 64 kb/s file the coded levels on the two
   sides of 2,668 band edges where the envelope falls by half agree with
   the coefficient's own band and not with the shifted one. FFmpeg's error
   is 14 to 30 dB below the sound.
4. **Line spectral pairs in a short block:** FFmpeg evaluates them over
   the first half, quarter or eighth of the band only. Over the whole band
   the envelopes of the 222 short blocks of two real files lie on average
   0.22 (in natural logarithms) from the long block's before them; as
   FFmpeg has it, 0.58. It does not disturb the reading of the bits.
5. **A long block that keeps a shorter one's envelope:** a coefficient's
   place in it is rounded once here, once a band in FFmpeg. At most 25
   steps of 16 bits, in one file of thirteen.
6. **A frame that cannot be decoded** is silence of its length, with a
   warning, and what was decoded before it in the packet is kept. FFmpeg
   gives nothing for the packet, and the rest of the file comes early.
7. **A frame longer than a packet:** FFmpeg counts the bytes it keeps
   eight times over and loses the frame.

## ASF

- The header's objects read: File Properties, Stream Properties (also
  inside Extended Stream Properties), Content Description, Extended Content
  Description, Metadata and Metadata Library (`WM/Picture` from any), the
  markers and script commands (to say they are dropped), and the three
  encryption objects. A file with one of those, or a stream whose flag
  says it, is protected.
- Data packets are all of one size. Read: single and multiple payloads,
  every length of every field, padding, error correction data (passed
  over), objects in pieces, compressed payloads (several small objects in
  one), and spread objects (the packets of version 1 files are woven, 20
  rows of three in one real file).
- `WM/TrackNumber` is the track; `WM/Track`, which counts from 0, stands
  in for it. Attributes that say how the file was made (`WMFSDKVersion`,
  `IsVBR`, peak values) are not tags and are left out without a word.
- **Which track.** Without `--audio-track`, the first audio stream that
  has a packet near the start: a file made for several bitrates may list
  streams it was not sent with.
- **Length.** The play duration less the first object's time. It is exact
  to a millisecond at least in files both encoders wrote; Microsoft's older
  ones state up to half a second more than there is, and the sound ends
  with its last packet. A file written as it was sent (broadcast), or cut
  short, is given its last object's time, as an estimate.
- **Seeking.** By the objects' times, in milliseconds, which say the frame
  exactly when they agree with the count of frames to within 0.08 of a
  frame (an object that starts with a short block has that block's time).
  The Simple Index, which files with video have, gives the first place
  looked at; without it, the place the time would have if the bytes were
  spread evenly. A second from the middle of ten minutes takes two reads
  of 64 KB. A file whose times drift from its sound (two of version 1 with
  video) is read from the start.
  The newer Index Object is not used.

## Checked

- **ffmpeg's encoders,** 224 files: versions 1 and 2, seven rates from
  8 to 48 kHz, mono and stereo, 24 to 320 kb/s, six seconds of tones,
  sweeps, noise and silence. The largest difference from ffmpeg 8.1.3 is
  0.019 of a 16-bit step; the signal is 126.9 dB or more above it.
- **Microsoft's encoders,** 13 files: FFmpeg's own collection of samples
  (samples.ffmpeg.org, `A-codecs`), three of version 1 and ten of version
  2, 16 to 64 kb/s and one of 192, whole or their first 1.5 MB. As
  shipped, the four version 2 files without noise coding are within 0.027
  of a step (127 dB or more); the others differ by which noise is drawn
  and by points 3 to 5 above, 14 to 35 dB below the sound. With FFmpeg's
  noise and points 3 to 5 as FFmpeg has them, put into a copy to see that
  nothing else differs: within 0.032 of a step and 121.6 dB or more in all
  but one, which is within 2.1 steps (105.6 dB): line spectral pairs,
  whose fourth root FFmpeg takes from a table. (The last packet of one
  file is cut in two, and is left out of this.)
- **Spans:** forty from each of those files, bit for bit what the whole
  decode has there.
- **Fixtures** (`tests/fixtures/wma`, `scripts/gen-wma-fixtures.py`): what
  neither encoder at hand writes is made bit by bit, with ffmpeg as the
  reference where it is right.
- 183,000 damaged files (bytes changed, cut short) with overflow checks
  on: none panicked, the slowest took 0.3 s.

**Never met in a real file:** a frame longer than a packet; an object in
compressed payloads that is sound; the Metadata Library's pictures;
version 1 with short blocks or the reservoir, and short blocks without
the reservoir (the block lengths are taken to be stated anew in each
packet; FFmpeg takes them once); WMA at 8, 11.025 and 48 kHz mono from
Microsoft's encoder. No file on the machine this was written on had WMA
sound, so nothing here was tried on a collection of music.

## Not done

- Professional, Lossless and Voice.
- Sound recorded with gaps: a lost packet is noticed in a stream with the
  reservoir (its frame is silence), but the time it held is not put back.
- WMA in AVI, WAV or Matroska.
- MP3 or uncompressed sound in ASF, though both have decoders here.
