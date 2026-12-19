# Changelog

All notable changes to Sublime. Newest first. Follows the Keep a Changelog
layout. Every push adds a line under Unreleased; cutting a release moves that
section under a version heading.

## [Unreleased]

### Added

- Decoders of our own for Vorbis and Opus (`io::vorbis`, `io::opus`), in the audio family. Vorbis: all of Vorbis I (codebook lookup types 0 to 2, floors 0 and 1, residues 0 to 2, coupling, block sizes 64 to 8192); against libvorbis on files of oggenc and ffmpeg (mono to 5.1, 8 to 96 kHz, quality -1 to 9) no sample is more than 2.4e-7 of full scale apart (135 to 137 dB). Opus (RFC 6716 with RFC 8251): SILK, CELT and hybrid frames of every size, mono and stereo, the redundant frames of a switch between modes, channel mapping families 0, 1, 2 and 255, pre-skip and output gain; on RFC 8251's twelve conformance vectors every packet's final range is the encoder's and every sample within one 16-bit step of the reference (SILK-only vectors bit for bit), and against opusdec SILK is equal to the sample and CELT within 2.4e-7. Lost packets are not concealed. `tests/vorbis_decode.rs`, `tests/opus_decode.rs`, `tests/opus_vectors.rs`.
- The sound of Ogg, Opus, Matroska and WebM files converts to WAV, AIFF, FLAC and MP3 (`converters::decode`, with both the audio and the media family): the first Vorbis, Opus or FLAC track is decoded into the audio hub (FLAC bit for bit), other tracks and chapters are dropped as a loss, tags are kept, and more than two channels are put in WAV's order with its speaker mask. `ogg` and `mkv` into `flac` stay the stream copy, which now decodes a Vorbis or Opus stream it cannot copy when the input is a file. `opus -> wav` and the like, which had no path, are one hop; `ogg`, `mkv` to `wav`, `aiff`, `mp3` no longer go through a FLAC copy. A packet whose framing is damaged is dropped with a loss; other codecs (AAC, AC-3) are refused with their name.
- `DOCS/benchmarks/ogg-wav.md` and `bench/pairs/ogg-wav.bash`: Vorbis and Opus to WAV against oggdec, opusdec and ffmpeg on 9 min 38 s of music, on one core: Vorbis 1.31 times oggdec, Opus 0.73 (CELT) and 0.83 (SILK and hybrid) times opusdec.

## [1.4.1] - 2026-12-12

### Fixed

- A copy into MP4, MOV or M4A from Matroska, WebM, Ogg or MPEG-TS asked for `layout: "faststart"` (`--layout faststart`) warns that the index is written last only when the file is written. In 1.4.0 a copy refused for a stream the target cannot hold, or failed for any reason, still carried that warning in `warnings` (and on the command line) beside its error. The warning now comes after what the copy itself said, in `convert`, `remux` read through and the command line alike (`converters::media::LAYOUT_CROSSED`). `wasm/media.mjs` checks a refused copy, a failed one (a cut) and one written.
- A copy that drops what the target cannot hold (`--drop-unsupported`, `dropUnsupported`) and is left with nothing to write fails with a code a program reads, where 1.4.0 gave `error: null` in the browser and no event on the command line: `error: { code: "no-streams", target, streams }` in `convert` and `remux` (planned and read through), `streams` being the streams dropped, shaped as for `stream-unsupported`, and the same event on the command line's JSON log under that code. The message says what happened: "nothing is left to write: m4a cannot hold track 2 (audio, vorbis; mkv, webm and ogg can), dropped as --drop-unsupported asks, and no other track is kept. Streams are copied, never re-encoded: convert to a container that holds it" (`dropUnsupported` in the browser). In the library the refusal carries `nothing_left` (`StreamsUnsupported::code`, `left_nothing`), raised by the stream filter, `container::start_writer` and `isobmff::remux::prepare` (`MediaError::NothingLeft`). Tests: `tests/cli.rs`, `wasm/media.mjs` (four pairs, `convert` and `remux` alike).
- In the browser, a copy refused for a stream the target cannot hold names the options as a page passes them: "leave the tracks out (noVideo, noAudio), or pass dropUnsupported to drop what webm cannot hold", where 1.4.0 said `no-video`, `no-audio` and `drop-unsupported`, the command line's flags without their dashes. The library hands each front end the refusal as data and the words for it come from the front end (`StreamsUnsupported::message` with a `Remedy` naming each option; `Display` is the command line's, which is unchanged). `convert`, `remux` planned and `remux` read through say the same.
- `remux` and `probe` read a `Blob` source into one buffer, used again for every read, where 1.4.0 made a new `ArrayBuffer` for each (`slice().arrayBuffer()`): for a copy read through four megabytes at a time that was a buffer of garbage a read, a gigabyte of it for a gigabyte's file, of which Firefox let 450 MB build up. The reads now go through the slice's stream with a reader that fills the buffer it is given (BYOB), which hands the same memory back; where a `Blob`'s stream has no such reader, each read is a buffer of its own as before. Two minutes of 1080p Matroska (99 MB) into MP4 under node: one buffer of 4 MiB where 1.4.0 made 24 (99 MB). `writeTo` still hands its callback a buffer of its own each time. `wasm/remux.mjs` checks that no read of a `Blob` is a buffer of its own, and that the bytes are the same without BYOB.
- `remux` read through from a `Blob` joins ranges of the source that go on one from the other into one slice, across the rounds the source is read in too (`wasm/sublime-media.js`, `assembler`; the planned copy within MP4 likewise). In 1.4.0 each round's pieces became a `Blob` of their own and a run that fell across two reads was two slices; a stand-in module that hands over 250 ranges, 200 of them one run, now makes 51 slices where 1.4.0 made 250 (`wasm/media.mjs`). `out.ranges` counts the slices the blob holds, and the module's count (`Recorder::copies`) no longer counts a run again after its pieces were taken. A video's frames are separated by headers in the source, so most copies of one stay a slice a frame (two minutes of 1080p Matroska into MP4 or Matroska: 3,600 slices before and after): `wasm/README.md` now says to write a large result in Firefox with `blob: false` and `writeTo`, not `download(out.blob)`, since Firefox copies a `Blob` of thousands of a file's slices whole into its parent process when it is given a URL (LimeKit measured a gigabyte more for a gigabyte of Matroska in 7,800 slices).

## [1.4.0] - 2026-12-11

### Added

- The size budgets of the media and audio browser bundles follow `remux` read through (the window, the recorder, the copy run a step at a time and the module's `file_stream`: 40 KB of `sublime-media.wasm`, 72 KB of its fast build), each about 2.5% over what is built: `sublime-media.wasm` to 608,000 bytes (it is 593,502; the budget was 567,000), `sublime-media-fast.wasm` to 988,000 (963,757; 915,000), `sublime-media-threads.wasm` to 922,000 (899,583; 860,000), `sublime-audio.wasm` to 847,000 (826,616; 806,000), `sublime-audio-fast.wasm` to 1,386,000 (1,352,399; 1,310,000), `sublime-audio-threads.wasm` to 1,404,000 (1,370,233; 1,339,000). The full modules and the binary fit theirs: `sublime.wasm` 3,752,401 bytes (budget 3,788,000), `sublime-fast.wasm` 6,152,577 (6,197,000), `sublime-threads.wasm` 5,823,719 (5,875,000), the binary 6,802,320 (6,925,000).
- `remux` in the browser copies out of Matroska, WebM, Ogg, Opus files and MPEG-TS without holding the file, in all three modules and both loaders (`wasm/README.md`, "Files without an index"). Made for LimeKit, whose videos of up to 1.5 GB in these containers went through `convert`, which holds the file twice over and cannot hold a gigabyte at all. `await sublime.remux(file, "mkv", "mp4")` (and `webm`, `ogg`, `opus`, `ts`, into `mkv`, `webm`, `ogg`, `opus`, `flac`, `mp4`, `mov`, `m4a` as far as `convert` goes, with every option) reads the file through once, four megabytes at a time by `File.slice`, and what comes out is byte for byte what `convert` writes, with its status, message, warnings and losses. From a `Blob`, `out.blob` is the new file, made as the source was read: frames of a Matroska or WebM source of 4 KB and more are slices of the source (`options.sliceBytes` moves the line), the rest bytes handed over a few megabytes a `Blob`. From `{ size, read }`, or with `options.blob: false`, the first pass only measures, and `out.writeTo(write)` reads the source again and writes the file in order as it is made, for an OPFS file or a stream on a phone. The module's new export is `file_stream`, behind the calls `remux` already made. `probe` of these files read 0.3 to 2.1 MB of a gigabyte already; it now also finds a Matroska file's tags when they lie after its clusters. Not this way: MP4, MOV, M4A and 3GP into Matroska, WebM or Ogg, and FLAC files (`no-path`: `convert` them).
- `wasm/remux.mjs`, run by `scripts/check-wasm.sh` on the three modules: every fixture into every container with nine sets of options through `remux` behind `read`, as a `Blob` and with `blob: false`, each against `convert`, its `error` for a refused copy included (907 copies and 911 refusals a module), 134 hostile files, files cut short, files of three slices read once in reads of 4 MiB with the module's memory not growing, two copies and a probe at once. With `SUBLIME_REMUX_LARGE=<dir>` it copies the files of a directory whatever their size and holds the process's and the module's memory to a fraction of the file's; `scripts/remux-large.sh` makes such files with ffmpeg (a gigabyte of 1080p, two hours of 480p, twelve hours of Opus, half a gigabyte of MPEG-TS, a VP8 recording without an index) and compares what the modules write with the command line's.
- A stream copy out of Matroska, WebM, Ogg, an Opus file or MPEG-TS can be run without holding the file read or the file written (`converters::sliced::Sliced`, `media::stream::slices`; `DOCS/formats/media.md`, "A copy read in slices"). The source is a window of the slices its host feeds (a read of bytes not there yet waits, names the range, and the demuxer's step is taken again), and the output is handed over as pieces: bytes made here, and for a frame that lies whole in the source (a Matroska frame stored plainly, each frame of a laced block) only its range. The demuxer, filter and muxer are the conversion's own, so the pieces put together are the conversion's bytes: `tests/sliced_suite.rs` holds every Matroska, WebM, Ogg and MPEG-TS fixture into every container with fourteen sets of options to that (some 1,500 copies and as many refusals, a copy refused for a stream the target cannot hold among them, with every read made to wait once, as a pass that only measures, on files long enough for a wait to fall inside any element, page or transport packet, cut short anywhere, damaged, and with sizes that lie). For it: `audio::Source::owned` and readers that keep their source (`MatroskaReader::owning`, `OggReader::owning`, `MpegTsReader::owning`), `stream::awaits`, `Packet::origin` (where a packet lies in the source file), `Pull::over`, `settle` and `ranges`, `Filter::owning`, `MatroskaMuxer::plan`, `OggWriter::owning`, `FlacStreamWriter::owning`, `container::start_writer` (the first half of `write_from`), and `limits::SLICE_WINDOW`. The Matroska reader no longer passes over a seek-index entry whose bytes had not arrived as if it pointed at nothing.

### Fixed

- The threaded loader starts the conversion worker before the pool (`wasm/sublime-threads.js`). The workers used to start together, and the module's first instance on the shared memory, the one that writes the data into it and the only one whose thread-local storage is the copy written with it, was whichever started first: usually a pool worker. The conversion worker's thread-locals then lay at address zero and began as zeros whatever they were declared as. Nothing showed it, because every thread-local the module had reads the same zeroed as declared (empty buffers, an empty list); the first one that does not (the copy `remux` reads through, below) crashed five starts in six. Starting costs one instantiation's wait more.

## [1.3.1] - 2026-12-11

### Fixed

- `SublimeThreads.encodeAudio` works. In 1.3.0 every call failed with "calls[call.kind] is not a function", with threads and with the fallback: the loader sent how the samples lie (`kind`: 0, 1 or 2) in the message field that names the call. The field is `form` now, and a call's name can no longer be replaced by one of its fields. `wasm/threads.mjs` encodes MP3 and FLAC from each form of samples through the threaded loader and each fallback; `wasm/agree.mjs` holds the three modules' `encodeAudio` to the same bytes (MP3 by quality and by bitrate, FLAC, WAV); `wasm/bundle.mjs` runs it on each threaded bundle.
- An option's name is taken in camel case or with dashes at every call of the module, not by `convert` alone: `remux(file, "mp4", "mp4", { noAudio: true })` answered "unknown option 'noAudio'" in 1.3.0, and `{ stripMetadata: true }` likewise, while `convert` took both. The loaders no longer rename anything: the module reads a name either way (`option_name` in `wasm/src/lib.rs`), for `convert`, `remux`, `encodeRGBA`, `encodeRGB`, `encodeAudio`, `createMuxer` and its tracks, so one place knows the names. `createMuxer`'s own options, listed in camel case, are taken with dashes too (`"expected-duration"`, `"fragment-duration"`). An unknown option is named as it was given.
- A `faststart` muxer made without `onData` writes a file no longer than its media and its index. In 1.3.0 it left the whole room reserved for the index in the file: `createMuxer("m4a", { audio: true, layout: "faststart" })` fed three seconds of Opus (56 KB) returned 4.2 MB, the default 4 MiB of padding. A muxer that gathers the file itself now leaves no room: at `finish` it puts the index in before the media, in exactly the bytes it takes (`reserve` and `expectedDuration` mean nothing there), and the file is as long as the one `layout: "end"` writes. With `onData` nothing changes: the room is left and what the index does not fill stays as padding, which `wasm/README.md` now says. In the library this is a fourth layout of the push muxer, `mux::Layout::Front`, whose `finish` hands the index back to be inserted (`Finished::insert`).
- A copy into Matroska, WebM, Ogg, an Opus or a FLAC file reports what it left out as a copy within MP4 does. In 1.3.0 `convert(webm, "webm", "webm", { noAudio: true })` answered `converted` with no losses where the same on an MP4 answered `converted-with-loss` and "the audio track (aac) was left out", and a cut of a WebM said neither what it kept nor that it started at an earlier key frame. Every container pair now reports, in the same words (`media::said`): each track left out by `--no-audio`, `--no-video` or `--audio-track` ("the audio track (opus) was left out", the codec named as `probe` names it), tags removed ("tags and other metadata were removed"), the stretch a cut kept ("cut to the stretch from 1.000 s to 1.500 s") as losses, and as a warning the key frame a cut starts at when that is not where it was asked ("the cut starts at 1.000 s, the key frame before 1.500 s: ..."). Such a copy is therefore `converted-with-loss` in the module and exit code 2 on the command line, as it already was for MP4.
- Matroska to MP4 no longer writes the source's old MP4 brands as tags. ffmpeg, writing a Matroska file from an MP4, records the MP4's `MAJOR_BRAND`, `MINOR_VERSION` and `COMPATIBLE_BRANDS` and its own name (`ENCODER`) as tags of the file, and each track's `HANDLER_NAME` and `VENDOR_ID` as tags of the track; 1.3.0 copied the first four into the MP4 as ordinary tags (ffprobe showed `MAJOR_BRAND=isom` beside the file's real `major_brand`) and reported the track ones as a loss. Tags that describe the file a copy was read from now stay behind whenever the container changes family: from Matroska or WebM into MP4, MOV, M4A, Ogg, Opus or FLAC, and the name of the writing program (`©too`) from MP4, MOV or M4A into Matroska, WebM or Ogg. Tags a person set cross as before, and so does `ENCODER` in an Ogg or FLAC file's comments or on a Matroska track, where it names the codec's encoder. Within a family (Matroska to WebM, MP4 to MOV) a file's tags are copied as they are. The loss for a Matroska track's tags that MP4 has no place for now names them ("tags of single tracks are left out: ENCODER") and is not raised for handler names alone.
- **Changed behaviour:** a stream copy no longer drops a whole stream unasked. Matroska with H.264 into WebM used to come out as a WebM of the sound alone, WebM with Vorbis into MP4 as a silent MP4, a transport stream with MPEG audio into MP4 without its sound, each `converted-with-loss` with one more loss line: a caller that checked only that the conversion worked shipped a video without its picture or its sound. Now a copy into a container that cannot hold one of the file's video, audio or subtitle streams is **refused** before anything is written, by every pair of containers (within MP4, MOV and M4A, among Matroska, WebM, Ogg, Opus and FLAC, and across), unless the stream was left out (`--no-video`, `--no-audio`, `--audio-track`) or the new `--drop-unsupported` (`dropUnsupported`) asks for such streams to be dropped, each then reported as a loss ("track 2 (audio, vorbis) was dropped: mp4 does not hold it"). The refusal names every such stream, not the first, and the containers that hold each: "mp4 cannot hold track 2 (audio, vorbis; mkv, webm and ogg can). Streams are copied, never re-encoded: convert to a container that holds it, leave the track out (--no-audio), or pass --drop-unsupported to drop what mp4 cannot hold (each reported as a loss)". It is machine-readable: in the module, `convert` and `remux` (both loaders) answer `status: "failed"` with `error: { code: "stream-unsupported", target: "mp4", streams: [{ index, kind, codec, holdableIn }] }` beside the message (`index` is the stream's place in what `probe` lists, from 0; `kind` is `video`, `audio` or `subtitle`; `codec` is `probe`'s name; `holdableIn` the ids of the containers written here that hold it); `error` is `null` on every other result. On the command line the refusal is exit code 1 with the message, and `--log-format json` logs `{"event":"streams_unsupported","code":"stream-unsupported","converter","target","streams":[{"index","kind","codec","holdable_in"}],"message"}` before the error. This includes subtitle tracks, which do not cross between MP4 and the other families or between MP4 and QuickTime: `mkv` with subtitles into `mp4` now needs `--drop-unsupported`. Left out as before, each with its loss: pictures and subtitles from a target that is sound alone (`m4a`, `opus`, `flac`, `ogg` as written here), and timecode and timed-metadata tracks. `wasm/README.md` has an Errors section; `DOCS/formats/media.md` says where it is decided.

## [1.3.0] - 2026-12-11

### Added

- MP3 and the containers are in one build (main's MP3 and FLAC speed work merged into the containers' branch). MP3 belongs to the `audio` family: a build with `media` alone has no MP3 and says so ("'mp3' (MP3 audio) is not in this build: it comes with the audio family, and this build has the media family"), and the `sublime-audio` browser bundles, built with both, read and write it beside the containers. With both families a path between MP3 and a container goes through FLAC, as WAV's does: `mp3 -> ogg`, `mkv`, `mp4`, `mov` and `m4a` decode the MP3 and store FLAC, and `ogg`, `mkv`, `mp4`, `mov` and `m4a -> mp3` work when the track is FLAC and otherwise fail saying what the file holds. A container's MP3 track is not yet copied out to an `.mp3` file or an `.mp3` file copied in as it is.
- The size budgets follow the merge of main's FLAC speed work and MP3 into the containers' branch, each raised to about 2.5% over what is built with all of it: the binary to 6,925,000 bytes (`size-budget`; it is 6,755,784, and the budget was 6,694,000 here and 6,420,000 on main), `sublime.wasm` to 3,788,000 (`wasm/size-budget`; 3,695,287, was 3,667,000), `sublime-fast.wasm` to 6,197,000 (6,045,007, was 5,981,000), `sublime-threads.wasm` to 5,875,000 (5,731,348, was 5,650,000). The `sublime-audio` bundles are built with `audio,media` here, so main's 455,000 / 667,000 / 763,000, which are for the audio family alone, do not apply: `sublime-audio.wasm` to 788,000 (`wasm/size-budget-audio`; it is 768,535, and the budget was 663,000 before MP3), `sublime-audio-fast.wasm` to 1,276,000 (1,244,316, was 1,062,000), `sublime-audio-threads.wasm` to 1,310,000 (1,277,753, was 1,091,000): MP3 and the tuned FLAC loops add 122 to 213 KB to each. The `sublime-media` budgets stand at 544,000, 875,000 and 825,000 (built: 535,377, 858,875, 810,417; 5 to 6 KB more than before the merge), and so do the other bundles'. The bundle table of `wasm/README.md` has the sizes built now.
- A browser bundle for video pages: `sublime-media.wasm`, `sublime-media-fast.wasm` and `sublime-media-threads.wasm` are the module with the media family alone, 530,085, 852,744 and 804,668 bytes (213, 267 and 271 KB with brotli), against 646,446, 1,035,421 and 1,064,461 for `sublime-audio` and 3.6 to 5.8 MB for the full modules. It changes a file's container between MP4, MOV, M4A, 3GP (read), Matroska, WebM, Ogg, Opus and MPEG-TS (read), takes the sound out of a video, mutes, strips tags, turns and cuts (`convert`, and `remux` for a file that stays on disk), describes a file (`probe`) and writes WebCodecs output (`createMuxer`), with `sublime-media.js` beside the loader as for the full modules. It has no audio codec: a FLAC file's frames are copied into and out of Ogg, Matroska and MP4, and `wav` and `aiff` come back `unknown-format` ("it comes with the audio family"). The `sublime-audio` bundles keep the containers (they are built with `audio,media`), so M4A, Opus and Ogg files work on an audio page as before. The zip now holds six bundles and `bundles.json` 19 modules. `scripts/check-bundles.sh` builds and tests it; `wasm/bundle.mjs` checks that its three builds export the media calls, probe, plan and mux as the audio bundle's do, convert a sample of every container and option alike, and have no path with a WAV in it.
- Size budgets for the `sublime-media` browser bundles, which the media family makes possible (the containers with no audio codec), each about 2.5% over what is built: `sublime-media.wasm` 544,000 bytes (`wasm/size-budget-media`; it is 530,085), `sublime-media-fast.wasm` 875,000 (`wasm/size-budget-media-fast`; 852,744) and `sublime-media-threads.wasm` 825,000 (`wasm/size-budget-media-threads`; 804,668). The `sublime-audio` bundles, now built with `audio,media`, were measured again and their budgets stand, still about 2.5% over: 646,446 bytes of 663,000, 1,035,421 of 1,062,000 and 1,064,461 of 1,091,000 (117 to 168 bytes more than before the family: its name and its list). The other budgets stand too: the binary is 6,527,784 bytes of 6,694,000, `sublime.wasm` 3,577,423 of 3,667,000, `sublime-fast.wasm` 5,842,805 of 5,981,000, `sublime-threads.wasm` 5,527,378 of 5,650,000.
- The video and audio containers are a family of their own, `media`, and no longer part of `audio` (breaking for a build that names families, before any release had the containers: `--features audio` is now WAV, AIFF and FLAC alone, and the containers take `--features media`, or `audio,media` for both; a build that names none has every format as before). `media` is MP4, MOV, M4A, 3GP, Matroska, WebM, Ogg, Opus and MPEG-TS, copied stream for stream, and it builds with no audio codec: `cargo build --release --no-default-features --features media` is a 1.2 MB binary that changes containers, takes the sound out of a video, mutes, strips tags, turns and cuts, and says of `wav` and `aiff` that they are not in this build. A FLAC file is in both families: its codec pairs (`flac` to and from `wav` and `aiff`) come with `audio`, and the copies of its frames into and out of Ogg, Matroska, MP4, MOV and M4A with `media`, which needs a frame's header and no decoder; with both, `wav -> ogg` and `mkv -> wav` plan through `flac` as they did. The two families share a little code, compiled when either is built (the tags and pictures model, the byte source, FLAC's frame header, checksums and metadata blocks: `DOCS/CONTRIBUTING.md`, Audio and media, lists it and what stays with each). In the browser, the media calls (`remux`, `probe`, `createMuxer`) and the loaders' import of `sublime-media.js` follow `media`; the `sublime-audio` bundles are now built with `audio,media` and convert what they did, byte for byte. Without the family the calls say "video and audio containers are not in this build: remux, probe and createMuxer come with the media family".
- The size budgets of the audio browser bundles are raised for the containers they now carry (MP4, MOV, M4A, 3GP, Matroska, WebM, Ogg, Opus, MPEG-TS, the media hub and the push muxers: 325 to 596 KB of each), each to about 2.5% over what is built: `sublime-audio.wasm` to 663,000 bytes (`wasm/size-budget-audio`; it is 646,329, and the budget was 340,000), `sublime-audio-fast.wasm` to 1,062,000 (`wasm/size-budget-audio-fast`; 1,035,253; was 460,000) and `sublime-audio-threads.wasm` to 1,091,000 (`wasm/size-budget-audio-threads`; 1,064,309; was 550,000). The other budgets stand: the binary is 6,527,528 bytes of 6,694,000, `sublime.wasm` 3,577,395 of 3,667,000, `sublime-fast.wasm` 5,842,674 of 5,981,000, `sublime-threads.wasm` 5,527,231 of 5,650,000, and the image, data and document bundles fit theirs.
- The video and audio containers are in the `audio` family, now that formats come in families (1.2.0): `--features audio` builds MP4, MOV, M4A, 3GP, Matroska, WebM, Ogg, Opus and MPEG-TS beside WAV, AIFF and FLAC, and a build without it says of each that it is not in this build. The `sublime-audio` browser bundles (small, fast and threaded) therefore have `remux`, `probe` and `createMuxer` as the full modules do. `sublime.js` and `sublime-threads.js` no longer import `sublime-media.js` outright: `load` imports it only for a module that has the containers, so a page with another bundle (`images`, `images-heic`, `data`, `documents`) need not ship it; there `createMuxer` and `probe` throw "video and audio containers are not in this build" and `remux` comes back `unknown-format`. `new Sublime(instance, module)` takes the imported `sublime-media.js` as a third argument for those who build it by hand. The release zip carries `sublime-media.js` beside the bundles. A `heic` build keeps the ISO BMFF box reader it shares with the containers (`io::isobmff::boxes`) and none of the rest.
- The size budgets follow the joined containers (the bridge between the two media models, the 34 pairs across them, WebM and Matroska in the one browser muxer, less the second muxer and the second AV1 record maker), each to about 2.5% over what is built: the binary to 6,694,000 bytes (`size-budget`; it is 6,530,288, and was 6,473,968 at the merge), `sublime.wasm` to 3,667,000 (3,577,267; 3,544,178 at the merge), `sublime-fast.wasm` to 5,981,000 (5,835,072; 5,789,201), `sublime-threads.wasm` to 5,650,000 (5,511,612; 5,473,628).
- `DOCS/formats/media.md` gains "The streaming half": what `media::stream` is, why it exists, how `stream::bridge` joins it to the shared model, which code still uses its types, and what folding it away would take. `DOCS/formats/streaming.md` (this branch's former `media.md`) is the detail of that half.
- One browser API for muxing and probing. `sublime.createMuxer(format, options)` in `sublime-media.js` now writes `"webm"` and `"mkv"` as well as `"mp4"`, `"mov"` and `"m4a"`, with the same shape for all (`video: true`, `audio: true` or `tracks`, `addVideoChunk`, `addAudioChunk`, `addChunk`, `finish` returning `{ size, warnings, bytes }`, output through `onData(bytes, position)`); the WebM and Matroska files are written by `io::matroska::push::PushMuxer` from tracks described by `media::webcodecs`. The separate WebM muxer this branch had (its `Muxer` class in `sublime.js`, `createMuxer(format, { tracks, onData })` with `addChunk(track, chunk, metadata)` and `finish()` returning `patches`, and the module's `muxer_open`, `muxer_add`, `muxer_finish`, `muxer_drop` and `output_position` exports) is removed before any release carried it: patches now arrive through `onData`, and a VP9 track's profile, level and depth are written from its codec string. `sublime.probe(file)` also reads Matroska, WebM, Ogg, Opus, FLAC and MPEG-TS files (tracks, codecs, sizes, tags, the duration when the file states one; no per-track sample counts, which need the whole file). `sublime.remux` still plans copies only between MP4, MOV, M4A and 3GP: for a Matroska, WebM, Ogg or MPEG-TS file at either end it answers `no-path` and says to use `convert`.
- Matroska, WebM, Ogg, Opus files, FLAC files and MPEG transport streams now convert into MP4, MOV and M4A, and MP4, MOV, M4A and 3GP into Matroska, WebM, Ogg, Opus and FLAC, without re-encoding: `sublime convert film.mkv film.mp4`, `sublime convert recording.webm clip.mp4`, `sublime convert broadcast.ts film.mp4`, `sublime convert song.opus song.m4a`, `sublime convert clip.mp4 clip.mkv`, `sublime convert clip.mp4 sound.opus`. 34 new pairs (`mkv|webm|ogg|opus|flac|ts -> mp4|mov|m4a`, `mp4|mov|m4a -> mkv|webm|ogg|opus|flac`, `3gp -> mkv`), each one stream copy. Into MP4 the index is written after the media in one pass (or in pieces with `--layout fragmented`), from a file or a pipe, in the memory of a few packets: a 1.04 GB H.264 and AAC Matroska file becomes an MP4 in 0.33 to 0.53 s and 10 MB of memory, where `ffmpeg -c copy` took 0.67 to 0.95 s and 74 MB, with the same stream MD5s. A track the target cannot hold (Vorbis, Theora or MPEG-2 video into MP4; anything but the web codecs into WebM) is dropped and reported; subtitle tracks, chapters, attachments and rotation do not cross yet and are reported. `--no-audio`, `--no-video`, `--audio-track`, `--strip-metadata` work in both directions, `--rotate` and `--layout fragmented` into MP4, `--start` and `--end` out of MP4; a cut into MP4 from another family is refused (convert first, then cut the MP4).
- `src/media/stream/bridge.rs` joins the two halves of the media hub: `Pull` makes the Matroska, Ogg, FLAC-packet and MPEG-TS demuxers `media::Demuxer`s (packets by decode time across tracks within a bounded look-ahead, a decode time that never goes back worked out for reordered video, a duration on every packet), and `drain` moves any `media::Demuxer` into a stream muxer through the filter. Two stream copies are never planned in a row for the MP4 pairs either (`Converter::copies_streams`).
- One set of stream-copy options for every container. Matroska, WebM, Ogg, Opus, FLAC and MPEG-TS conversions now read the options MP4, MOV and M4A do (`media::options::CopyOptions`): `--no-audio`, `--no-video`, `--audio-track <n>`, `--strip-metadata`, `--start`, `--end` (`noAudio`, `noVideo`, `audioTrack`, `stripMetadata`, `start`, `end` in the module). `--track` is gone, before any release carried it: `--track audio` is `--no-video`, `--track video` is `--no-audio`, `--track <n>` for an audio track is `--audio-track <n>` (counted among the audio tracks, and a number the file does not have is now an error); keeping one track of any kind by its position has no equivalent. `--rotate` and `--layout` mean nothing to Matroska or Ogg, so those pairs do not claim them and the flag is warned of. `--end` at or before `--start` is a usage error for every container.
- The two container branches are merged: MP4, MOV, M4A and 3GP (`src/io/isobmff`, the media model in `src/media`) beside Matroska, WebM, Ogg, Opus, FLAC packets and MPEG-TS (now under `src/media/stream`). The size budgets are set to about 2.5% over what the merged tree builds: the binary to 6,636,000 bytes (`size-budget`; it is 6,473,968), `sublime.wasm` to 3,633,000 (3,544,178), `sublime-fast.wasm` to 5,934,000 (5,789,201), `sublime-threads.wasm` to 5,611,000 (5,473,628).
- The container benchmarks (`DOCS/benchmarks/mkv-remux.md`, `ogg-remux.md`; `bench/run.sh mkv-remux`, `ogg-remux`) against `ffmpeg -c copy`, mkvmerge and mkvextract, and the `matroska-demuxer`, `webm-iterable`, `ogg` and `mpeg2ts` crates: a 959 MB Matroska file remuxes at about 2,000 MB/s of input in 10 MB of memory (ffmpeg 750 to 900 in 76 MB, mkvmerge 1,240 to 1,550 in 57 MB) and a 286 MB Opus podcast rewraps at 650 MB/s in 5 MB (ffmpeg 104), with every stream's MD5 unchanged. Not won: FLAC into and out of Ogg runs at about 0.8 of ffmpeg's rate, and the gigabyte rows varied between runs on a loaded machine.
- The size budgets are raised for the containers (Matroska and WebM, Ogg, MPEG-TS, the media hub and the push muxer: about 240 KB of the binary and 145 to 280 KB of each module), each to about 2.5% over what is built: the binary to 6,465,000 bytes (`size-budget`; it is 6,306,240, and the budget was 6,220,000), `sublime.wasm` to 3,512,000 (`wasm/size-budget`; 3,426,529; was 3,365,000), `sublime-fast.wasm` to 5,700,000 (`wasm/size-budget-fast`; 5,562,422; was 5,415,000) and `sublime-threads.wasm` to 5,400,000 (`wasm/size-budget-threads`; 5,268,649; was 5,145,000). Containers count with the audio family for the per-family builds to come.
- The WebAssembly module muxes WebCodecs output: `sublime.createMuxer("webm", { tracks, onData })` (or `"mkv"`) returns a muxer whose `addChunk(track, chunk, metadata)` takes `EncodedVideoChunk`s and `EncodedAudioChunk`s as the encoders hand them out, with tracks given as decoder configurations (`codec`, `codedWidth`/`codedHeight` or `sampleRate`/`numberOfChannels`, `description`; the encoder's `metadata.decoderConfig` fills in the rest). The file is written piece by piece through `onData(bytes, position)` in the memory of one cluster and a two-second queue that orders the tracks' chunks; `finish()` writes the Cues and returns the three patches (segment size, seek index, duration) for an output that can seek. An AV1 track, for which browsers' encoders give no `description`, gets its `av1C` from the sequence header in its first key chunk. In `sublime.js` and, with every method a promise, `sublime-threads.js`. The module's `convert` takes the container options as `track`, `noAudio`, `stripMetadata`, `start`, `end` (`wasm/README.md`, "Audio and video containers").
- Containers: Matroska, WebM, Ogg, Opus files and MPEG transport streams, moved between one another without re-encoding. `sublime talk.webm talk.mkv`, `sublime clip.mkv clip.webm`, `sublime talk.webm talk.opus` (the Opus track, as an Opus file), `sublime song.flac song.oga` and back (the same frames in Ogg), `sublime broadcast.ts film.mkv`. Read: Matroska and WebM as a stream of elements (sizes "not known" as a browser's MediaRecorder writes them, Xiph, EBML and fixed lacing, SimpleBlocks and BlockGroups, tags, chapters, attachments, header-stripped and zlib-compressed frames, what is stored after the clusters when the file can be rewound); Ogg pages with their checksums, multiplexed and chained streams, Opus, Vorbis, FLAC and Theora; MPEG-TS (PAT, PMT, PES; H.264 and HEVC as length-prefixed NAL units with an `avcC` or `hvcC` built from the stream, AAC from ADTS, MP3, MP2, AC-3, E-AC-3, MPEG-2 video). Written: Matroska and WebM (a cluster at each key frame, Cues, a seek index, the duration; the three fields known only at the end are written over the start of a file and left "not known" for a pipe, where the file still plays), Ogg with Opus, Vorbis and FLAC (page positions counted from the packets, so exact from any source), and FLAC files from Ogg FLAC or Matroska. MPEG-TS and Theora are read only; nothing is decoded, so a track the target cannot hold is dropped and reported, and the conversion fails when none is left. No path chains two stream copies (`opus` to `wav` is not offered through Matroska and FLAC, which could copy nothing).
- Options for containers, on the command line and in the module: `--track audio|video|<n>`, `--no-audio`, `--strip-metadata` (tags, cover pictures, track names, chapter titles, a Vorbis stream's own comments), `--start` and `--end` (seconds or `h:mm:ss.fff`). A cut copies streams, so video starts at the key frame at or before `--start`; Opus is cut to the sample (pre-skip and the last page's position, or CodecDelay and DiscardPadding in Matroska). With or without an option a container converts to itself: `sublime recording.webm fixed.webm` gives a MediaRecorder file its index and length.
- The media hub (`src/media`, `DOCS/formats/streaming.md`): the tracks and packets containers move without decoding, a codec table that maps to Matroska CodecIDs and MP4 sample-entry fourccs both ways, and the filter that selects tracks, strips metadata and cuts at key frames. `DOCS/formats/matroska.md`, `ogg.md` and `mpegts.md` say what each reader and writer does and leaves out.
- The size budgets are raised for the media containers (MP4, MOV, M4A, 3GP: the index reader, the writers, the copy planner, the push muxer and the tags; about 174 KB of the binary and 120 to 222 KB of each module), each to about 2.5% over what is built: the binary to 6,390,000 bytes (`size-budget`; it is 6,236,424, was 6,062,456 before the containers, and the budget was 6,220,000), `sublime.wasm` to 3,485,000 (`wasm/size-budget`; 3,401,731; was 3,282,045 under 3,365,000), `sublime-fast.wasm` to 5,650,000 (`wasm/size-budget-fast`; 5,511,900; was 5,289,676 under 5,415,000), and `sublime-threads.wasm` to 5,355,000 (`wasm/size-budget-threads`; 5,226,835; was 5,032,002 under 5,145,000). Nothing was trimmed to fit. The containers sit with audio for now; a build without them waits for the per-family features.
- The container copies measured on a 946 MB file (`DOCS/benchmarks/mp4-remux.md`, a new pair, `bench/run.sh mp4-remux 1024`): MOV to MP4 with the index first at 3686.5 MB/s against `ffmpeg -c copy -movflags +faststart` at 1556.5 and MP4Box at 1119.0, in 7.5 MB of memory against 77.3 and 19.0; with the index last 4597.8 against ffmpeg's 2219.4; fragmented 2991.2 against 1850.2; the audio alone in 16 ms against 186 and 36; an MP4's index moved to the front at 4008.7 against 1372.5, MP4Box at 3026.0 and the `mp4` crate at 2651.7; the index read in 3.1 ms against `mp4parse`'s 138.4. Every output was first decoded by ffmpeg and its packets compared with the source's. One line fails: reading the index peaks at 6.8 MB against `mp4parse`'s 5.9. In the module under node, a copy of the same file is planned in 9 to 15 ms from 428 KB read in 3 reads, and the muxer takes two hours of chunks (553,504) at 1.4 microseconds each, holding 14 MB (34 at `finish`). Five alternated rounds on a machine in use (load 11.5 to 15.5).
- Video and audio in the browser without holding the file, in both loaders (`wasm/README.md`, Video and audio files). Made for LimeKit, to do in the page what it ran FFmpeg for:
  - `await sublime.remux(file, "mov", "mp4", options)` is `convert` for a file that stays where it is: the module reads only the file's index, by `File.slice`, and the result is a `Blob` made of slices of the source around a new index. A gigabyte is copied into another container, muted, stripped of its metadata, turned or cut in the time it takes to read its index, in a few megabytes of memory; the browser reads the source only when the blob is downloaded or written. `result.pieces` is the plan itself and `result.writeTo((bytes, position) => ...)` streams it, for a source that is not a `Blob` (`{ size, read(offset, length) }`) or a sink that is a file handle.
  - `await sublime.probe(file)`: what a media file holds (tracks, codecs, sizes, rotation, durations, key frame counts, tags), from its index.
  - `sublime.createMuxer("mp4", { video: true, audio: true, onData })`: a muxer for WebCodecs. An encoder's output callback passes straight through (`mux.addVideoChunk(chunk, metadata)`, `mux.addAudioChunk(chunk, metadata)`, or `addTrack(decoderConfig)` and `addChunk(track, chunk)`); codec strings and `description` become the sample entries (`avcC`, `hvcC`, `av1C` read from the first key frame when there is no description, `vpcC` from the codec string, `esds`, `dOps`, `dfLa`); the file is written through `onData(bytes, position)` a piece at a time in constant memory, as MP4, MOV or M4A, with `layout: "end"` (one pass), `"faststart"` (room reserved for the index, which is written into it at the end) or `"fragmented"` (nothing ever written back; what Media Source Extensions take). With the first two a chunk's bytes never enter the module: it is told their size and times.
  - `sublime.js` and `sublime-threads.js` now import `sublime-media.js`: ship it beside them (the release zip carries it). With the threaded loader the muxer's calls return promises.
  - Checked under node on the three modules (`wasm/media.mjs`, in `scripts/check-wasm.sh`): a planned copy is byte for byte what `convert` writes, for ten conversions; planning a 47 KB file with 44 KB of samples reads under 16 KB of it; the muxer's files, fed ffmpeg's packets shaped as `EncodedVideoChunk`s, read back with every sample, and ffmpeg decodes them and finds the packets it wrote (`scripts/media-check-wasm`). Not run in a browser with real encoders yet.
- Video and audio containers: MP4, MOV and M4A convert into one another, and 3GP is read, without decoding anything. `sublime convert clip.mov clip.mp4` changes the container; `sublime convert clip.mp4 sound.m4a` keeps the audio alone; and a file converts into its own format with the stream-copy options: `--no-audio` (mute), `--no-video`, `--audio-track 2`, `--strip-metadata` (tags, cover art, location, device, dates, names and timed-metadata tracks), `--rotate 90|180|270` (the track's matrix: players turn the picture, no frame is touched), `--start 1:30 --end 2:45` (a cut; the picture starts at the key frame before, and an edit list on every track makes the rest exact), and `--layout faststart|end|fragmented` (the index first by default, at no cost: a copy knows every size before it writes, so there is no second pass and it works into a pipe). The tracks' samples are copied bit for bit with their timing, edit lists, rotation, codec configuration and tags: H.264, HEVC, AV1, VP9 and VP8 video; AAC, Opus, MP3, FLAC, ALAC, AC-3, E-AC-3 and uncompressed audio; subtitle and other tracks within a family. A file is read from an index at either end or from movie fragments, and only the index is ever read, so a file of any size is copied in the memory of its index. A track left out, tags removed and a cut are reported as losses. Checked against ffmpeg on 23 fixtures it wrote, copied into each container in each layout (207 files): every one decodes cleanly and gives ffmpeg the source's packets, pictures and sound (`scripts/media-check`). `DOCS/formats/mp4.md` has what is read, written and left out. The binary grows by about 175 KB and is over `size-budget` until the budget is raised (a later entry).
- A push muxer in the library, `sublime::io::isobmff::mux::Mp4Writer`: packets in as they arrive (from an encoder, or another container's demuxer), an MP4, MOV or M4A out, holding only the file's index. Three layouts: the index after the media (one pass), in room reserved before it (fast start, written back at the end), or fragmented (nothing ever written back). `converters::container::write_from` is a whole conversion from any `Demuxer` through it, and `converters::container::plan` gives a copy as pieces (bytes made here and ranges of the source) for a host that does the copying itself.
- The WebAssembly modules' `convert` takes the four containers and the options above (`{ "strip-metadata": true }`, `{ rotate: 90 }`, `{ start: 12.5, end: "1:30" }`), and `formats()` lists them, with two new option types, `boolean` and `time`. The modules also export the calls a page needs to copy a file it does not hold and to mux encoded chunks (`file_begin`, `file_feed`, `file_plan`, `file_info`, `mux_open`, `mux_track`, `mux_chunk`, `mux_finish`); the JavaScript that uses them follows.
- The media model, `src/media` (`DOCS/formats/media.md`): what every video and audio container is to convert through. Tracks (kind, codec, the codec's configuration in one agreed form, timescale, language, edit list) and packets (track, decode and presentation time, duration, key flag, and the bytes or the range of the source they lie in), with `Demuxer`, `PacketSink` and a `Source` read by ranges, so that moving a stream between containers copies bytes and never holds the file. `media::options::CopyOptions` is the one set of stream-copy options (tracks left out, tags removed, the picture turned, a cut, where the index goes); `media::webcodecs` makes a track from a WebCodecs decoder config, and `media::configs` the codec records an encoder leaves out (AV1's from a key frame, VP9's from the codec string, AAC-LC's from the rate and channels). Nothing converts through it yet: the containers follow.
- The audio bundle's size budgets are raised for MP3, each to about 2.5% over what is built: `sublime-audio.wasm` to 438,000 bytes (`wasm/size-budget-audio`; it is 427,174, and the budget was 340,000), `sublime-audio-fast.wasm` to 651,000 (634,777, was 460,000), `sublime-audio-threads.wasm` to 744,000 (725,421, was 550,000). The decoder and encoder are 106 to 196 KB of the bundle; the bundles without the audio family are unchanged.
- The size budgets are raised for MP3 (the decoder and the encoder with its psychoacoustic model: about 200 KB of the binary and 100 to 190 KB of each module), each to about 2.5% over what is built: the binary to 6,420,000 bytes (`size-budget`; it is 6,263,200, and the budget was 6,220,000), `sublime.wasm` to 3,468,000 (`wasm/size-budget`; 3,383,101, was 3,365,000), `sublime-fast.wasm` to 5,607,000 (5,470,442, was 5,415,000), `sublime-threads.wasm` to 5,333,000 (5,203,078, was 5,145,000). Audio is a format family, and MP3 output is what lets a page drop a 10 MB ffmpeg.
- MP3 is written: `sublime song.wav song.mp3`, from WAV, AIFF and FLAC, with our own encoder (psychoacoustic model, block switching on attacks, mid/side stereo, bit reservoir). `--quality` 1 to 100 sets a variable bitrate on LAME's `-V` scale (100 is `-V0`, about 240 kbps on the music measured; 80, the default, is `-V2`, about 175; 50 is `-V5`, about 115); the new `--bitrate` asks for a constant rate instead (`--bitrate 192`; 32 to 320 kbps at 32, 44.1 and 48 kHz, 8 to 160 at the lower rates); `--effort fast` trades about 3% of size for speed. One or two channels at 8 to 48 kHz: nothing is resampled or mixed down yet, so 96 kHz or 5.1 input is refused with a message that says so. Tags and cover art are written as ID3v2. The file starts with LAME's description frame, so a decoder (ours, LAME's, ffmpeg's, a browser's) gives back exactly the samples that went in. Frames are analysed on every core and the bytes are the same on one. Measured against LAME over thirteen recordings with a noise-to-mask score written for the purpose (a proxy, not a listening test: `DOCS/benchmarks/wav-mp3.md`): level at `-V5`, 0.6 dB behind at `-V2`, 1.0 dB behind at `-V0`, 0.9 to 1.6 dB behind at constant rates; 0.8 times LAME's speed on one core (1.1 times with `--effort fast`), 3.4 times on all of them. The MP3 decoder is half the speed of mpg123 and minimp3 (`DOCS/benchmarks/mp3-wav.md`).
- The WebAssembly module writes MP3 (`convert(bytes, "wav", "mp3", { quality: 80 })`, or `{ bitrate: 192 }`), the same bytes from all three modules, and takes samples a page already holds: `sublime.encodeAudio(audioBuffer, null, "mp3", options)` (an `AudioBuffer`, an array of `Float32Array` channels, or interleaved `Float32Array` or `Int16Array` frames with `{ sampleRate, channels }`; the export is `encode_audio`), to MP3, FLAC, WAV or AIFF with no WAV made first. On `SublimeThreads` it is a promise. `formats()` lists MP3's `quality`, `bitrate` and `effort`. `wasm/README.md`, MP3 and samples from an AudioBuffer.
- MP3 is read: `sublime song.mp3 song.wav` (and to AIFF and FLAC). Our own decoder for MPEG audio Layer III at every rate of MPEG-1, MPEG-2 and MPEG-2.5, constant, variable and free-format bitrates, mid/side and intensity stereo: every sample within one 16-bit step of the reference decoder on the ISO conformance streams, in the memory of one frame. The samples an encoder added around the audio are cut away when the file says how many (LAME's description frame), so a decoded file is as long as what was encoded, to the sample; tags and cover art are read from ID3v2, and from APEv2 and ID3v1 when the input is a file. Damaged frames become silence, with a warning. Layer I and II are not read. `DOCS/formats/mp3.md`.

### Changed

- The audio bundle's size budgets are 455,000 / 667,000 / 763,000 bytes (small, fast, threaded) for FLAC's speed work and MP3 together; each fitted alone.
- The FLAC benchmark is rerun after the speed and size work (`DOCS/benchmarks/wav-flac.md`, fourth run): on one core every time row now passes (fast 1.31 and 1.34 times `flac -0`, balanced 1.53 and 1.12 times `flac -5`, max 1.21 and 1.19 times `flac -8`, decode 1.10 and 1.23 times `flac -d`), 29 of 30 size rows pass (25), and on the performance cores seven of eight time rows (three). What still fails: max against `flac -8 -j 16` on the 96 kHz input (0.96), one size row at max by 0.004%, and peak memory except at balanced and max on the 16-bit input with threads; on one core 4.6 of our 5 to 7 MB is the program itself.
- FLAC files are a little smaller at balanced and max. Balanced no longer trusts its estimate of the stereo pairing when the two cheapest pairings are within a sixteenth of each other: the channels of both are then coded and the sizes compared. Over the ten benchmark recordings its files are 0.32% smaller than `flac -5`'s (0.26% before) and smaller on all ten (nine before), for a quarter more time, which leaves it at 1.6 times `flac -5` on one core. Max runs the three predictors expected cheapest of its nine fits (two before): 0.10% smaller than `flac -8` over the ten, as before, but no larger on nine recordings (six before), and larger by 0.004% on the tenth, for 2% more time at 44.1 kHz and 9% at 96. Fast is as it was: 3.7% smaller than `flac -0`. What was measured and not kept, because none of it buys a tenth of a percent at max without doubling the time: blocks of several sizes (every 4096-sample block also coded as halves, quarters and eighths, the smallest kept: 0.10%, 0.14% and 0.15% smaller for two to four times the time), predictors refitted by reweighted least squares (0.02 to 0.03% for half again the time), more predictors run (0.01% for a fifth more time), finer Rice partitions and the neighbouring partition orders counted exactly (under 0.01%), all four stereo channels coded with all nine fits (under 0.01% for twice the time), and longer predictors above 48 kHz, where a subset stream may have up to 32 coefficients (sixteen: 0.13% and 0.05% smaller on the two 96 kHz recordings for a fifth more time, which is the whole of max's margin over `flac -8` there; 32: 0.03% more for twice the time). `flac -8` is within 0.15% of what this format gives at its block size and order, and so are we.
- A FLAC encode on many cores holds less, and what it holds no longer depends on how the threads happen to run. The frames waiting to be written were not bounded: a worker was given blocks while fewer than three were being encoded for it, and a frame encoded but waiting its turn behind a slower one did not count, so on a busy machine hundreds piled up (561 frames and as many buffers at the end of one 1.1 GB encode on four cores; peak memory of the same encode read anything from 9 to 24 MB). The bound is now on blocks handed out and not yet written. Beside that: the window tables of an effort are made once and shared by every worker (nine tables of a block each at max, which each of sixteen workers held); every buffer of an encoder and of a block in flight is given its full size when it is made, so none is grown and copied while frames are encoded; the tables the predictor's cost is estimated from are as wide as the order in use; and the thread that takes the MD5 signature, the one at full load in a fast encode on sixteen threads, only hashes: each worker packs its block's samples into the bytes that are hashed, and they reach the signature as the frames are written (1.50 seconds of that thread for a 1.1 GB input before this branch, 1.02 now; 0.98 to 0.91 on the thread that reads and hands out the blocks). Peak memory on sixteen threads, median of five: 13.5 to 8.1 MB at fast, 17.4 to 11.7 at balanced and 25.9 to 12.2 at max on the 16-bit input (`flac -j 16`: 6.0, 12.7 and 13.0), and 14.5 to 12.0, 21.7 to 19.3 and 34.5 to 20.4 on the 24-bit 96 kHz one (6.3, 13.1 and 13.9). On one core it is 5.4 to 7.2 MB as before, of which 4.6 is the program itself (its code and the C library's; `flac` is 3.0 before it reads a sample) and under 1 MB the encoder's. The bytes written are the same.
- FLAC encodes faster at every effort, most at fast, which now passes `flac -0` on one core (it was 0.78 to 0.87 of it) with files still smaller than `flac -0`'s on every recording: the 16-bit benchmark input in 2,772 million cycles against `flac -0`'s 3,810, the 24-bit one in 3,217 against 4,361; balanced in 4,296 against `flac -5`'s 8,598. The residual is written two Rice codes a store into a word whose advance is counted, not branched on, with the quotients taken beforehand in vector lanes; the sums the encoder chooses by (the five fixed predictors' residuals, the Rice partitions' totals, the exact count of each parameter and its two neighbours, now one pass for the three) are 32-bit in runs short enough not to overflow, so they stay in vector lanes; and the stereo pairing is estimated from the left and the right alone (the side's second-order residual is the difference of theirs and the mid's half their sum), so only the two channels that are coded are made. Fast and balanced files differ from before by a few bytes in a megabyte where the mid's estimate rounds differently (0.001% on the benchmark inputs); max writes the bytes it wrote.
- FLAC decodes faster than `flac -d` on one core (it was 0.83 to 0.88 of it): the 16-bit benchmark input in 3,567 million cycles against `flac`'s 4,040, and the 24-bit one in 3,842 against 5,183, with the MD5 change above. A Rice code is taken from the bit window with one shift where it took three. A linear predictor is undone in 32-bit arithmetic where the stream's sums fit it (the reference decoder's own rule, so 16-bit audio), and for predictors of up to eight coefficients (eleven in 32 bits) every term of a sample's sum but the newest sample's is made a turn early, so a sample waits on one product, one sum, a shift and the residual. The output is the same bytes: 285 streams from the reference encoder at 19 settings decode to what `flac -d` writes.
- FLAC's two checksums cost less, in both directions, and the bytes are the same. The MD5 signature of the samples was a third of a decode or a fast encode on one core, at 6.0 cycles a byte; it is 4.8. What bounds MD5 is the path from one step's result to the next (the mixing, a sum, the rotation, a sum), and the compiler, free to reorder a step's four additions, put the constant or the mixed value where it added one or two operations to that path: each step's other terms are now summed first and passed through `black_box` so they stay one number, the second round's mixing is split into its two halves (they share no bit, so they add, and only one waits on the step before), and the 64 steps are written out. The frame CRC-16 takes sixteen bytes a step where it took eight (1.2% of a decode). Decoding the 16-bit benchmark input on one core: 3,964 to 3,567 million cycles; a fast encode: 3,123 to 2,772.

### Fixed

- The push muxer holds less: a chunk of the index costs twelve bytes, not sixteen, and the index is no longer copied whole to be written at the end. Measured in the module on two hours of video at 30 frames a second with audio (553,504 chunks): 14 MB held while muxing, 34 MB at `finish`. What `wasm/README.md` said of it is corrected: the index is 4 to 16 bytes a chunk (a few megabytes an hour, not one or two), the room `faststart` leaves by default (4 MiB) holds about three quarters of an hour at 30 frames a second, and `expectedDuration` now reserves 3 KiB a second, enough at 60.

## [1.2.0] - 2026-12-10

### Added

- Browser bundles: `sublime-<version>-wasm.zip` carries five modules with some formats only beside the full ones, each small and fast, and the image and audio ones threaded too (`sublime-<bundle>[-fast|-threads].wasm`). With brotli, small: `sublime-images.wasm` (PNG, JPEG, WebP, BMP, TGA, QOI, Netpbm, ICO, TIFF) is 197,587 bytes against 1,106,337 for `sublime.wasm`, `sublime-images-heic.wasm` 296,041, `sublime-audio.wasm` (WAV, AIFF, FLAC) 131,657, `sublime-data.wasm` (the data formats, Excel and OpenDocument spreadsheets) 204,942, `sublime-documents.wasm` (documents, PDF, Pages, Numbers) 907,110; `sublime-images-heic-threads.wasm` is 422,177 against 1,483,063 for `sublime-threads.wasm`. A bundle converts its formats as the full module does, byte for byte; `formats()` and `paths()` list only those, a format it leaves out comes back `unknown-format` with "not in this build" (`encodeRGBA` too, in a bundle without images), and one without PDF refuses `addFont`. A threaded bundle loads with `sublime-threads.js` and falls back to the same bundle's fast and then small file (`fallbackNames`; `options.fallback` overrides). `bundles.json` in the zip lists every module with its families, formats, variant, loader, size and brotli size, for a page to pick the smallest that covers a conversion. `wasm/README.md` (Bundles) has the table and the format.
- Format families as Cargo features, so a build can leave formats out: `cargo build --release --features images,data`. The families are `data` (CSV, TSV, JSON, JSON Lines, YAML, TOML, XML), `spreadsheets` (Excel, OpenDocument spreadsheet), `documents` (Markdown, HTML, text, Word, OpenDocument text, RTF, EPUB), `pdf`, `iwork` (Pages, Numbers), `images` (PNG, JPEG, WebP, BMP, TGA, QOI, Netpbm, ICO, TIFF), `heic`, `audio` (WAV, AIFF, FLAC) and `game`; a build that names none has every one, as before. A conversion is in a build when both its formats' families are. `sublime formats` lists what the build converts and ends with what it leaves out, and naming a format left out, by extension or by `--to`/`--from`, fails with "'heic' (HEIC image) is not in this build: it comes with the heic family, and this build has the images family". The Linux binary is 1.3 MB with `images`, 1.4 MB with `data,spreadsheets`, 1.6 MB with `images,data`, against 5.8 MB. The full build is unchanged: the same code, function for function (`DOCS/STATE.md` has how that was checked).
- The size budgets are raised for audio (WAV, AIFF, FLAC: about 280 KB of the binary and 130 to 250 KB of each module), each to about 2.5% over what is built: the binary to 6,220,000 bytes (`size-budget`; it is 6,065,200, and the budget was 5,920,000), `sublime.wasm` to 3,365,000 (`wasm/size-budget`; 3,281,917; was 3,180,000), `sublime-fast.wasm` to 5,415,000 (`wasm/size-budget-fast`; 5,282,080; was 5,200,000), and `sublime-threads.wasm` to 5,145,000 (`wasm/size-budget-threads`; 5,017,693; was 4,900,000). Audio is a format family of its own: in the full binary and modules, and to be built alone as a `sublime-audio.wasm` once the per-family features land.
- FLAC is written: `sublime take.wav take.flac`, from WAV and AIFF, with `--effort fast|balanced|max` (balanced by default). Our own encoder: linear prediction fitted under one window (balanced) or nine (max, the fits ranked by the energy each leaves in every stretch of the block before any is run), quantised coefficients, the predictor order picked by its expected cost, fixed predictors beside it, Rice partitions searched and then counted exactly, the cheapest of the four stereo pairings, wasted bits and constant blocks. Frames are encoded on every core and written in order. The streams are subset streams that `flac -t` verifies, with the MD5 signature of the samples, the tags as Vorbis comments and the pictures as PICTURE blocks. Float input becomes integers (32-bit float to 24 bits, 64-bit to 32), reported as a loss. Written to a pipe rather than a file, the stream's signature is left unset (as `flac` itself leaves it), with a warning.
- The WebAssembly module converts audio as the command line does (`convert(bytes, "wav", "flac", { effort })`): its input is all in memory, so tags stored after a WAV's samples are found, and its FLACs carry their MD5 signature. Measured against `flac`, ffmpeg, sox and the Rust crates on ten public-domain recordings (`DOCS/benchmarks/wav-flac.md`, `wav-aiff.md`): at the default effort the FLACs are smaller than `flac -5`'s on nine recordings of ten and encode a third faster on one core; `max` matches `flac -8`'s size; `fast` and decoding on one core are slower than `flac`.
- Audio: WAV and AIFF convert both ways, and FLAC is read. `sublime song.flac song.wav`, `sublime take.wav take.aiff`. WAV is read and written as integer PCM of 1 to 32 bits and 32- and 64-bit float, with the extensible header (valid bits, speaker mask) and RF64/BW64 past 4 GiB; AIFF and AIFF-C as big-endian PCM, little-endian `sowt`, and `fl32`/`fl64` floats, with the 80-bit sample rate; FLAC decodes every stream the format describes (all subframe kinds, Rice and Rice2 partitions, wasted bits, the stereo modes, 4 to 32 bits, any block size), bit for bit, and checks the result against the stream's MD5 signature (a mismatch is reported as a loss). Tags (title, artist, album, track, date, genre, comment, copyright, and any other field) and pictures cross every pair: WAV keeps them in `LIST`/`INFO` and an `id3 ` chunk, AIFF in its text chunks and an `ID3 ` chunk, FLAC in Vorbis comments and PICTURE blocks. Every conversion streams: a file of any length converts in the memory of one block. Nothing is resampled or mixed.
- A third WebAssembly module, `sublime-threads.wasm`, in every release's `sublime-<version>-wasm.zip` with its loader (`sublime-threads.js` and `sublime-threads-worker.js`): the fast module's code with threads, so the image readers and writers use several cores in the browser as they do on the command line, and write the same bytes. On a 4000 by 3000 photograph in Firefox with 8 threads it takes under half the time of the browser's own canvas encoders (PNG to JPEG 102 ms against canvas at 221 and the fast module at 198; JPEG to PNG 194 against 451 and 558; canvas pixels to PNG 274 against 425 and 963), reads a HEIC into JPEG in 97 ms where the fast module takes 455, and writes one in 4.1 s where it takes 21.3; Chrome is alike. One conversion stays faster on canvas: pixels already on a canvas into JPEG (49 ms against 102). Documents and data are not faster. `DOCS/benchmarks/wasm.md` has the measurements and `wasm/README.md` the full account. In short:
  - **API.** `Sublime`'s, with every method a promise: `const sublime = await SublimeThreads.load(url, { threads, pool, fallback, worker, maximumMemory })`, then `await sublime.convert(bytes, from, to, options)` (the same result object), `formats()`, `paths()`, `formatFor(name)`, `addFont(bytes, { face })`, `fonts()`, `clearFonts()`, `uncovered(text)`, `ready()`, and `close()`. `sublime.threaded`, `threads`, `workers` and `module` say what was loaded.
  - **Headers.** Threads need shared memory, which a browser gives only to a cross-origin isolated page: `Cross-Origin-Opener-Policy: same-origin` and `Cross-Origin-Embedder-Policy: require-corp` on the document and on `sublime-threads-worker.js` (a browser refuses a worker script without the second).
  - **Workers.** `threads` is `navigator.hardwareConcurrency` capped at 8, or `options.threads` (1 to 32). `load` starts `2 * threads + 3` workers before it resolves (19 by default on 8 cores or more, 11 on 4): one runs the conversion, off the main thread, and `2 * threads + 2` are the pool the module's threads run on. None is started later in normal use; a conversion that ever found the pool busy would get one more.
  - **Fallback.** Where `crossOriginIsolated` is false or `SharedArrayBuffer` is missing, `load` loads `sublime-fast.wasm` from beside the threaded module, or `sublime.wasm` on an engine without SIMD, and runs it in one worker behind the same API (`sublime.threaded` is false); the threaded module is not downloaded. `fallback: false` makes it reject instead, with an error naming the headers.
  - **Crashes.** A trap on any thread ends that call with `crashed: true` (a panic's own message included), and the workers and memory are made again for the next call; fonts must be added again, as before.
  - **Pixels.** `await sublime.encodeRGBA(width, height, pixels, to, options)` and `encodeRGB`, as on `Sublime` (below): the same pixel format and holders (`Uint8ClampedArray`, `Uint8Array`, any typed array, `DataView`, `ArrayBuffer`), the same options, the same bytes out. `convert` takes the same holders. `copy: false` is accepted and has no effect: the result is always a copy, since the module's memory is shared with its workers and a view of shared memory is refused by `Blob` and transfers.
  - **Memory.** The shared memory reserves 4 GiB of address space (halved down to 256 MiB where the engine refuses; `maximumMemory` sets the first request), grows as conversions need it and never shrinks until `close()`; `sublime.memoryBytes` reads its size (48 to 120 MiB after a 12-megapixel conversion on 8 threads). `wasm/README.md` has what to ask for on phones and machines with few cores.
- Images can be resized as they are written: `--width` and `--height` (alone, the other side keeps the aspect ratio), `--fit contain|cover|fill|inside` with both (`contain` by default; `cover` crops the centre, `inside` never enlarges), `--scale 0.5`, and for icons `--sizes 16,32,48` in place of the standard sizes. Every image writer takes them (PNG, JPEG, WebP, HEIC, TIFF, BMP, TGA, QOI, the Netpbm formats, ICO), a PDF page made from an image takes its resized size, and a picture read out of a PDF is resized too; with any of them an image converts to its own format (`sublime convert photo.jpg thumb.jpg --width 1024`). The module's `convert` takes the same names (`{ width: 64 }`) and `formats()` lists them. A resize is reported as a loss (`resized from 6000x4000 to 1024x683`, and what `cover` cropped). Shrinking averages each pixel's area and enlarging uses Lanczos-3, colour premultiplied by alpha, 16-bit samples kept 16-bit, a few rows held whatever the image's height: a 6000 by 4000 PNG goes to a quarter in 6.4 MB, about five times as fast as ImageMagick and 2.6 times the image crate on one core (`DOCS/RESIZING.md`, `DOCS/benchmarks/resize.md`). Out-of-range values, `--scale` with a side, and a target past the size limits are refused; without these options every conversion writes the same bytes as before.
- `sublime.encodeRGBA(width, height, pixels, to, options)` in the WebAssembly module (and `encodeRGB`; the export is `encode_pixels`): pixels a page already holds, written as an image with no file format in between. Straight from a canvas:

  ```js
  const img = ctx.getImageData(0, 0, w, h);
  const out = sublime.encodeRGBA(img.width, img.height, img.data, "png", { effort: "fast" });
  ```

  The pixel format is `ImageData`'s: RGBA, eight bits a channel, alpha not premultiplied, rows from the top down, no padding, `width * height * 4` bytes. `pixels` may be a `Uint8ClampedArray` (what `ImageData.data` is), a `Uint8Array`, any other typed array or `DataView`, or an `ArrayBuffer`; none is copied in JavaScript. One copy is made, into the module's memory (3 ms for 48 MB), and each row goes to the image writer from there: no container is built or parsed and the image is not copied again. The result is `convert`'s, and so are the options, the resize options among them (`{ width: 320 }` writes a thumbnail). `to` is any image format that is written (PNG, JPEG, lossless WebP, HEIC, TIFF, BMP, QOI, PDF, ...). Pixels that are opaque throughout are written without an alpha channel, which is most of the gain for PNG: a 4000 by 3000 canvas into PNG takes 488 ms where the same pixels as an RGBA PAM file through `convert` took 754, and 274 with `effort: "fast"` (Firefox's canvas: about 330, and 17% more bytes than the fast PNG); into JPEG 120 ms where the PAM took 131, which is the encoder's own time (canvas: 49).
- `copy: false` among the options of `convert` and `encodeRGBA` returns `result.bytes` as a view of the module's memory in place of a copy (6 ms for 48 MB; nothing measurable for a JPEG): valid until the next call on that instance, for a result used at once (`new Blob([result.bytes])`). The default is still a copy the caller owns and can transfer. `convert` and `addFont` take any typed array, `DataView`, or `ArrayBuffer`, as `encodeRGBA` does.

### Changed

- Building the WebAssembly modules (`scripts/check-wasm.sh`) needs a second target, `wasm32-wasip1-threads` (`rustup target add wasm32-wasip1-threads`), for the threaded module, which has a size budget of its own (`wasm/size-budget-threads`, 4,900,000 bytes; the module is 4,770,512, 1,858,433 gzipped. The budget was 4,760,000 for the module as first built, 4,695,739; image resizing, `encodeRGBA`, the quick PNG level and the faster WebP decoder from `main` add 74,773 bytes to it, as they did to the fast module, and the new figure leaves it the room the fast module's has). `sublime.wasm` and `sublime-fast.wasm` are byte for byte what they were.
- The fast WebAssembly module's size budget (`wasm/size-budget-fast`) is 5,200,000 bytes, from 5,050,000: image resizing, `encodeRGBA` with the quick PNG level and the faster WebP decoder, and the SIMD kernels and threads to come are each worth their bytes and together pass the old line (5,073,874 with the first two). The small module's budget is unchanged (3,154,085 of 3,180,000).
- The WebAssembly module reads its input where the page wrote it. It handed every converter a stream, so a reader that wants its file whole (WebP, HEIC) or goes over it twice (JSON to CSV, the delimiter of a CSV, a bottom-up BMP, Pages to XLSX) first took a copy of the whole input; it now hands them the file in memory, as the command line hands them a file, and those readers borrow it. The bytes written are the same (7,346 conversions of 495 fixtures compared against 1.1.4's module).
- WebP decodes sooner, to the same pixels (the suite of 224 files is still bit-exact against libwebp). Lossless: a 4000 by 3000 photograph in 198 ms against 309 in the fast WebAssembly module (0.15 s against 0.25 on the command line), so WebP to JPEG there is 273 to 331 ms against 384. What changed: the bit reader refills eight bytes at a time and is asked once a run of pixels, not once a code, whether the data ran out; green's code table is indexed by eleven bits (its alphabet holds the color cache's slots, whose codes are ten bits and more: half a photograph's pixels took a second lookup); a channel with one value is not read (alpha in an opaque image); every pixel goes into the color cache as it is written; the predictor is chosen once for a run of tiles, not once a pixel, with a loop for each common one; and the transforms are undone a row at a time, all of them while the row is at hand. Lossy: 7 to 16% sooner (the coefficient tokens are read without a call each).
- `--effort fast` is a faster PNG, not the balanced one under another name. Until now fast wrote exactly what balanced writes for every deflate format; for PNG (and the PNG images in an ICO, and image pages in a PDF) it now deflates the same filtered rows with a quick level of its own: greedy matching against the one earlier position that shares a hash of four bytes, a step between searches that grows where nothing repeats (a photograph's rows), short matches taken only when their literals would cost more, and the same blocks and Huffman codes as the other levels. On a 4000 by 3000 photograph, one core: the PNG in 152 ms against 521 in the fast WebAssembly module and 1.6% more bytes; JPEG to PNG 314 ms against 614. Against zlib-ng (Python's `zlib`) on the same filtered rows, as bytes of the raw rows and time on one core: a photograph 60.5% in 132 ms (level 1: 59.5% in 309, level 6: 57.5% in 662), a screenshot 3.63% in 4.5 ms (3.60% in 5.9, 3.44% in 16.8), a graphic 0.67% in 3.9 ms (0.66% in 4.1, 0.59% in 14.9). The pixels are the same (every image fixture's fast PNG decodes, by our reader and by Pillow, to what its balanced PNG decodes to), and balanced and max write the bytes they wrote. TIFF and the ZIP-based documents still write at fast what they write at balanced.

### Fixed

- The threaded WebAssembly module no longer crashes now and then with `memory access out of bounds` (`crashed: true`) on a conversion that grows its memory, which is mostly the first one after `load`. On a busy machine it was one HEIC to PNG in 170 on 2 threads and one in 20 on 5 to 16, and CI met it once. The cause is in how V8 shares a growing memory between threads: a thread goes on believing the old size until it next enters a function, and `memory.fill` and `memory.copy` check their bounds against that size, so a thread that had waited for the allocator while another thread grew the memory trapped on its first use of a block in the new pages. The module's allocator now brings a thread up to date (`memory.grow(0)`) before it hands out such a block, and the loader does the same before a view of the memory in JavaScript and before a pool worker runs a thread: none in 17,920 conversions that crashed 308 times before. The output never changed; a conversion either crashed or was right. `scripts/check-wasm.sh` runs the new `wasm/threads-stress.mjs`, which failed every time before the fix.
- The WebAssembly modules' `status` follows the file converted, as the command line's exit code does. A conversion along a path that is lossless for some files and not others reported `converted-with-loss` for every file, also when `losses` was empty: a 64 by 48 8-bit PPM to PNG, which the command line converts with exit 0, or a Pages document to Word that lost nothing. It is now `converted` when nothing of this file was reported lost, and `converted-with-loss` when something was or when the path loses something of every file (into JPEG or HEIC, a document into Markdown). `message` still says what the path may lose, so a `converted` result can carry one. All three modules and both loaders; the status is built in the module (`wasm/src/lib.rs`), so the loaders did not change.

### Changed

- `sublime-fast.wasm` reads and writes JPEG faster: a 4000 by 3000 photograph from PNG to JPEG in 167 ms where 1.1.4 took 209, from raw pixels to JPEG in 57 where it took 100, and a JPEG decoded in 72 where it took 99 (node, one core; in Firefox PNG to JPEG 105 ms against 150, and against the browser's own canvas at 153 to 166). Seven loops of the JPEG codec (the inverse and forward DCT, the quantizer, the colour conversions and the chroma upsampling) have hand-written 128-bit vector code in that module where the compiler's own was slow. The files written and the pixels read are the same bytes as before and as `sublime.wasm` and the command line give, which have no such code. The module is 7,681 bytes larger (5,007,834). `DOCS/benchmarks/wasm.md` has each kernel's measurement and the ones that were tried and left out.
- Writing a JPEG no longer branches on the sign of each coefficient it codes, a guess the processor lost half the time: a tenth to a sixth off the encoding in the fast module (raw pixels to JPEG 67 ms to 57) on top of the kernels, in every build, with the same bytes written.

## [1.1.4] - 2026-12-10

### Added

- A second WebAssembly module, `sublime-fast.wasm`, in every release's `sublime-<version>-wasm.zip` beside `sublime.wasm`: the same converter built for speed (opt-level 3 and 128-bit SIMD) where `sublime.wasm` stays built for size. It is loaded the same way (`Sublime.load("./sublime-fast.wasm")`) and writes the same bytes. On a 4000 by 3000 photograph in node it takes half to two thirds of the small module's time, and a quarter for lossless WebP: PNG to JPEG in 270 ms where the small module takes 543, JPEG to PNG in 689 where it takes 1,262, HEIC to PNG in 993 where it takes 1,827, JPEG to lossless WebP in 353 where it takes 1,315, PNG to HEIC in 22.7 s where it takes 46.5; a 41 MB workbook goes to CSV in 2.2 s where it takes 7.6. In Firefox it is level with the browser's own canvas encoders on PNG to JPEG and JPEG to PNG, where the small module takes one and a half times as long. It is 4,961,006 bytes (1,826,862 gzipped) against 3,093,385 (1,318,919), under its own budget (`wasm/size-budget-fast`), and needs an engine with WebAssembly SIMD (Chrome and Edge 91, Firefox 89, Safari 16.4, node 16.4); a page that must run on older ones loads `sublime.wasm` when the fast module does not compile. Neither module has threads, which is most of what still separates them from the command line on large images; `DOCS/benchmarks/wasm.md` has the measurements and what threads would take.
- The WebAssembly module takes fonts from the page: `sublime.addFont(bytes)` (the export `add_font`). A written PDF is set in Helvetica and Courier, which hold Western European text only; the command line finds a font on the machine for anything else, and the module, which can read none, set every such character as `?`. A page now adds TrueType (`.ttf`) or CID-keyed CFF (`.otf`, every CJK font) files, alone or in a collection (`{ face }`), at any time, and they are used as installed fonts are: per character, the first font added that has it, subset and embedded. A font that cannot be embedded (name-keyed CFF, WOFF, a damaged file) is refused when added, with the reason. The bytes are held once in the module's memory, not copied per conversion. `sublime.fonts()` lists them, `sublime.clearFonts()` drops them, and `sublime.uncovered(text)` says which scripts a text needs that no font held covers, so a page fetches a font only when a document wants one. No font is bundled. `wasm/README.md` has the whole account.
- The module's `convert` result says what the file lost, not only what the path may lose: `losses` (each loss the converters reported), `uncovered` (the characters a PDF had no font for: how many, each script's share, a sample; `null` otherwise), and the converters' own warnings in `warnings`. `message` ends with the losses, after `In this file:`. Until now the module dropped all of it.
- The module's `formats()` lists each format's `read_options` and `write_options`, as its README said it did: for every option its `name` (the key `convert` takes), `flag`, `type` (`integer` with `min` and `max`, `choice` with `values`, or `text`), `default` where there is one, and a one-line `description`, enough to build an options panel from. `--font` is left out there (fonts come through `addFont`), and `--jobs` was never a format's option.
- `--log-format json` has one more event, `uncovered_characters` (`converter`, `characters`, `scripts` as `[{script, characters}]`, `sample`), beside the loss that says the same in words.

### Fixed

- PDFs written by the WebAssembly module no longer turn Cyrillic, Greek, Japanese, and every other character outside WinAnsi into `?` without a word: with fonts added (above) they are set, and without, the result reports it. The module's fidelity text said "with fonts installed on this machine", which is false in a browser; it now says the fonts are the ones the host supplied.
- A PDF's characters that no font covers are reported with what they were, on the command line and in the module alike: `9 characters no installed font covers set as ?: Cyrillic 6, Han 3 (Привет日本語)` where it said `9 characters no available font covers set as ?`.
- The WebAssembly module and the benchmarks build from a checkout that sits inside another one (a git worktree under the main checkout): `wasm/Cargo.toml` and `bench/Cargo.toml` each name themselves a workspace root, where cargo used to climb to the outer checkout's manifest and refuse ("current package believes it's in a workspace when it's not"). The built module is byte for byte the same.
### Fixed

- Images and documents are no longer joined through PDF. `sublime check png csv` used to plan `png-to-pdf -> pdf-to-markdown -> markdown-to-csv`, and converting wrote an empty file and exited 0; `csv -> png` planned `csv-to-markdown -> markdown-to-pdf -> pdf-to-png`, which always failed with "page 1 holds no image". An image set on a PDF page holds no text or table, and a page set from text holds no image to take out, so the planner now treats a PDF of pictures and a PDF of writing as two places: 540 paths that could not produce anything are gone (image to document or data, and document or data to image; 1,162 paths before, 622 now), `check` and `convert` exit 3 with "no conversion path" for them, also under `--via pdf`, and the WebAssembly module's `paths()` no longer lists them. Every converter and every other path is unchanged: an image still goes into a PDF and comes back out of a scan, and documents and tables still go to PDF and PDF to documents.
- PDF no longer has paths to the table formats (CSV, TSV, JSON, JSON Lines, Excel, OpenDocument spreadsheet, Numbers, TOML, YAML, XML). They were planned through `pdf-to-markdown`, but the PDF reader does not find tables, so there was never a table to write: the result was an empty file. `check` and `convert` now exit 3 with "no conversion path from 'pdf' to 'csv'", also when `--via` names the document between, and the WebAssembly module's `paths()` does not list them (612 paths, where the fix above left 622). PDF to Markdown, HTML, text, Word, OpenDocument, RTF, EPUB and Pages is unchanged, and the ten paths come back by themselves when the reader learns tables.
- A conversion that carries over nothing of its input fails instead of writing an empty result. A document without a table going to CSV, TSV, JSON, JSON Lines, Excel, OpenDocument or Numbers (and on to TOML, YAML or XML) ends with "the document has no table to convert" and exit 1, where it wrote an empty file, an empty sheet or `[]` with a warning; so does a Numbers document without a table. A PDF none of whose pages has text (a scan, an image set on a page) going to a document or text ends with "the PDF has no text to convert" and exit 1, where it wrote an empty document. No file is left behind, and the WebAssembly module answers `failed` with the message where it answered `converted-with-loss` with 0 bytes. An input that is itself empty (an empty document, a PDF of blank pages) still converts to the empty output it is, with the warning it had.

## [1.1.3] - 2026-12-09

### Changed

- A large PNG is read faster on a machine with several cores, to the same pixels: an image of 2 MiB or more has its data inflated on a thread of its own while the reading thread checks the file, undoes the row filters, and writes. A 4000 by 4000 photograph goes to PPM in 50 ms where it took 69 and to QOI in 115 where it took 154 (1.5 MB more memory at the peak). The WebAssembly module, which has no threads, reads as before.
- Everything stored with deflate inflates faster again, on any number of cores: 10 to 28% fewer cycles a byte across photographs, flat images, CSV, and Markdown. A table entry now says in its low bits every bit its symbol takes, so one shift consumes it; runs of literals decode in a loop of their own that keeps its state in registers; and a short match from a few bytes back, most matches in a PNG's rows, is copied a word at a time instead of by a call. With the thread above, a 4000 by 4000 photograph goes from PNG to PPM in 42 ms where it took 69.
- CRC-32 over anything of 128 bytes or more is no longer mostly setup, so whatever is checked in pieces is checked several times faster: a ZIP entry (Word, Excel, OpenDocument, EPUB, Pages) and a PNG's chunks, which are 8 KiB each as libpng writes them. The checksum was computed as four interleaved streams and joined by squaring and multiplying 32 by 32 bit matrices, whose bit tests the processor could not predict: 70,000 cycles and more for an input of any size, a tenth of the processor time of a 1.5 MB Pages document to text and most of the check of a PNG's 8 KiB chunk. The streams are now joined by products of polynomials, about 1,200 cycles, and start at 4 KiB. A 3440 by 1440 wallpaper goes from PNG to PAM in 26% fewer cycles. The checksums are the same, and the binary is smaller.
- An image with color or transparency is written to PGM, and a gray one to PPM, in loops over whole pixels: an RGBA wallpaper goes to PGM in 23% fewer cycles, to the same bytes.
- A lossless WebP with a palette (a graphic of up to 256 colors) is read in less than half the time and memory: its rows are written straight from the packed color indexes, where the whole image was first expanded to four bytes a pixel and read back. A 4000 by 4000 flat image goes to PNG in 35 ms where it took 77, at a 40 MB peak where it took 98.
- PNG output is written faster on a machine with several cores, to the same bytes: each 256 KiB part's rows are now filtered and checksummed on the thread that compresses the part, where one thread did both for every part, and choosing a row's filter takes a quarter of the instructions. A flat 4000 by 4000 image goes from PPM to PNG in 15 ms where it took 24 and from QOI in 18 where it took 26; a photograph from PPM in 47 where it took 59. PDF images share the path.
- TGA is read and written two to three times faster, to the same bytes: a 24-bit or 32-bit pixel is reordered, compared, and repeated in registers, where a pixel width known only once the file was open made each a call. A flat 4000 by 4000 image goes from TGA to PNG in 34 ms where it took 88 and from PNG to TGA in 27 where it took 72; a photograph in 85 and 89 where it took 140 and 130.
- A Pages document's tables reach Excel in a fraction of the memory and time, as the same workbook byte for byte: a document of 100,000 table rows (500 tables) converts at a 27 MB peak in 0.3 s where it took 280 MB and 0.55 s, the same rows as rich-text cells (57 MB of package) at 30 MB in 0.75 s where they took 840 MB and 2.4 s, and a report of 1,000 small tables between paragraphs at 39 MB where it took 134 MB. The package is no longer read whole: the file's entries are read as they are needed, the document is read with a stand-in for each table, and each table's rows are then read from its tiles and written to its sheet before the next table is opened. A table whose cells Markdown would change (markup characters, mixed formatting, several paragraphs, merged cells) still goes through Markdown, alone; `sublime paths` and `check` show the same two converters as before. The WebAssembly module converts as it did.
- The binary is 170 KB smaller than the December work left it (5,615,168 bytes, 224,832 under its budget) and the WebAssembly module 67 KB smaller (3,092,349, 87,651 under), with every fixture converting to the same bytes and no benchmark shape slower; `DOCS/benchmarks/binary.md` has the map of where the bytes are and what was tried.
- The WebAssembly module no longer carries the directory it was built in: its 125 source locations read `src/...` as the binary's do, where each held the full path of the checkout. The module is about 4 KB smaller as released and the same size wherever it is built.
- Searches for a single character in the Word, HTML, RTF, EPUB, Markdown, and PDF code go through one shared search instead of a copy compiled into each call (8 KB less in the binary); HTML to Markdown and to text take 1.2% fewer instructions.
- JSON to CSV and to JSON Lines, JSON Lines to JSON, and YAML to JSON take 1.0 to 1.3% fewer instructions: the tokenizer's and the YAML parser's error paths are out of their loops. 3 KB less in the binary.
- XML to JSON takes 7% fewer instructions and Markdown to HTML and to text 3% fewer, in a binary 11 KB smaller: the XML parser's error paths and the Markdown, HTML, and text writers' set-up are no longer compiled into the loops and callers around them. Output is unchanged.
- The Adobe-Japan1 table that reads Japanese PDF text without a ToUnicode map no longer repeats the JIS X 0208 table: the runs of kanji the two share are stored once (15 KB less in the binary and the WebAssembly module). Every CID reads as before.
- Error messages of the HEIC, JPEG, TIFF, TOML, and font readers are built in one place each rather than at every point an error can arise (7 KB less in the binary); TOML to JSON, HEIC to PNG, and TIFF to PNG take 0.5% fewer instructions.
- The Word and OpenDocument readers look up an attribute read a few times a document (a style's, a section's, a drawing's) through one function, where the search was compiled into each of 37 places; the lookups made for every run and paragraph stay inlined. 22 KB less in the binary, and Word to Markdown, HTML and text take 0.2% fewer instructions.
- Whole numbers in attribute text (counts, levels, indices, sizes in the Word, OpenDocument, Excel, RTF, HTML and PDF readers) are parsed by one shared function where the parse was compiled into each of about seventy places (14 KB less in the binary); what is accepted is unchanged.
- CSV and TSV are read by one compiled reader where three were built, one for each kind of input (about 6 KB less in the binary); the output is unchanged.
- JSON is read by one compiled tokenizer where three were built, one for each kind of input the converters hand it (about 16 KB less in the binary); it reads through its own buffer, so nothing is slower and the output is unchanged.
- The HEIC encoder's three rankings of a block's prediction modes share one compiled sort (about 10 KB less in the binary); the encoded bytes are unchanged.
- The binary and the WebAssembly module are smaller with nothing removed: short lists that are sorted once (file lists, font tables, footnotes, icon sizes) share one copy of the stable sort where the compiler had made one for each, about six kilobytes a call. Outputs are unchanged.
- A plain text file converts to Markdown and to HTML without being held in memory: it is checked and then read a piece at a time, so a 56 MB text reaches Markdown at a 4.5 MB peak, from 60 MB, in 57 ms, from 80 (HTML: 38 ms, from 55); the output is unchanged. Text from a pipe, in UTF-16, or in a Japanese encoding is read whole, as before. Reading any text document (Markdown, HTML, plain text) looks for NUL and the ISO-2022-JP escape in one pass where it made two.
- The binary's size budget is 5,920,000 bytes (from 5,840,000) for the direct route from Pages tables to Excel workbooks, which reads a document's tables one at a time instead of building the whole document (about 62 KB; the module does not carry it).
- The WebAssembly module's size budget is 3,180,000 bytes (from 3,140,000) for the December performance work: Pages, PNG and inflate, WebP, PDF, and Excel together add about 31 KB to the module (1.1.2: 3,117,164), while the native binary shrinks.
- Documents reach Markdown, HTML, and plain text with less work, from Word, OpenDocument, RTF, EPUB, and Pages alike: whether a run is hidden text is read from the style chains already resolved (it was two walks and two allocations a run), and a run is searched for bare web and email addresses only when it holds an `@`, a `://`, or a `www.`. Pages -> text takes 15% fewer instructions on the benchmark's styled shape and 28% fewer on prose; the output is unchanged.
- Pages documents read in about half the work: an attribute table's entries are read in a straight line where three nested field readers ran for each, a paragraph is scanned once for its end, its tabs, and its length in UTF-16 units, and a document whose streams decompress to under 16 MB is decompressed once, not twice. With the line above, Pages -> text, Markdown, and HTML take 44 to 46% fewer instructions on the benchmark's styled shape and 55 to 59% fewer on prose, at 40 and 26 MB peak where they took 48 and 31; the output is the same byte for byte on every fixture.
- Pages -> `pages-json` takes 56% fewer instructions on the benchmark's styled shape and 43% fewer on prose, at 26 and 22 MB peak where it took 47 and 28: a text storage's attribute tables, most of a text document's fields, are written from their encoded bytes without a tree entry for each field, numbers are written without a string of their own, and schema names without a scan for escapes. The JSON is the same byte for byte.
- A Pages document's text is no longer copied out of the stream it was decompressed into: the object tree keeps that buffer as its own and points into it, so the text and the style tables of a document are read where Snappy wrote them. Pages to text, Markdown, HTML, Word, and `pages-json` touch 4 to 6 MB less memory on the benchmark's 1.5 and 2.5 MB documents (a fifth fewer page faults to `pages-json`, a sixth to text on prose), which is 5 to 7% of the wall clock of a conversion that short. A read that keeps few of a stream's objects still packs what it keeps, so a table document's memory is what it was.
- A Pages document's body is read with fewer passes and fewer copies: one scan of a paragraph finds its end, whether it is ASCII (its length in UTF-16 units then being its bytes), and whether it holds a tab or a mark at all, where three scans ran; the body's blocks are read into one vector sized for them and moved to their sections once (a document of one section keeps that vector), where they were gathered with their offsets and copied twice; a paragraph's section is found by walking the section tables forward, not by two binary searches; and the text's length is counted for comments only when there are any. With the two lines above, Pages -> text takes 7% fewer instructions on both benchmark shapes and 9 to 12% less time.
- A Pages document's styles are looked up faster: the list, paragraph, and character style of a run are tried against the last few style objects seen before the identifier is hashed, since a document's runs name a handful of styles over and over. 9% fewer instructions on the benchmark's styled shape to text, Markdown, and HTML, 7% on prose.
- The count of a Pages body's paragraphs, which sizes the vector they are read into, is taken in vector compares; counted a byte at a time it was an eighth of the instructions of a prose document to text.
- Snappy, which every Pages and Numbers stream is stored in, is decompressed into a buffer allocated once at the length the stream's chunks declare, each element written by position: a literal or a copy of up to sixteen bytes is one fixed sixteen-byte move where there is room, a longer copy four at most, where each was an append to a growing vector. 4 to 5% fewer instructions for a Pages document to text; a block that produces more or less than it declares fails with the error it always had.
- A document's paragraphs reach Markdown, HTML, and plain text without an allocation each for the formatting marks open inside them (from Word, OpenDocument, RTF, EPUB, and Pages alike).
- A run of text is searched for a bare web or email address by the bytes an address is rare for (an `@`, a `:`, two `w` in a row) and no longer stops at every full stop on the way: 2% fewer instructions for a prose document to Markdown, HTML, or text, from any document format.
- The benchmark harness times the Pages document pairs as they are: nine runs a command on one fast core, each writing a new file. Left to the scheduler on a processor with two kinds of core, one binary measured 35 to 54 MB/s from run to run (70 to 72 pinned), and an output that replaced the last run's cost a writeback of up to 14 ms at the rename; an `out-*` output is now removed wherever it stands in the command, not only as its last word. On that harness Pages -> text runs at 75 and 86 MB/s on the two benchmark documents, Markdown at 71 and 78, HTML at 75 and 90, and `pages-json` at 84 and 84, against the goal of 50 (`DOCS/benchmarks/pages-text.md`).
- Pages documents with tables and Numbers workbooks read in less memory and less work; the output is unchanged. A Pages document of 100,000 rows of rich-text table cells to Excel peaks at 844 MB, from 1,662 MB, in a third fewer instructions; a Numbers table of 200,000 rows to CSV peaks at 83 MB, from 109 MB. The binary is 43 KB smaller.
- A table cell of plain text is written to Pages as an entry of the table's string list, as Pages itself keeps one, instead of a text storage of its own; a cell with formatting, several paragraphs, a list, a field, or a tab is written as before. A document of 100,000 table rows is 23 MB instead of 60, takes 1.16 GB to write instead of 2.49, and reads back to Excel at a 395 MB peak in a sixth of the instructions. The files read back to the same Markdown, HTML, Word, text, and Excel output as before. Not yet opened in Apple Pages: see `STATE.md`, Blockers.
- Word, Markdown, HTML, and text to Pages take less memory on a long document: the body's style tables are encoded as they are computed instead of listed first, and the document is released before the package is compressed. A 15.6 MB Word document of 170,000 formatted runs peaks at 57.8 MB, from 65.8 MB (the 64 MB line it narrowly missed), in a tenth fewer instructions; the package written is the same.
- Reading a PNG is faster: rows filtered with Sub, Average, or Paeth are undone in loops the compiler turns into vector code. In instructions on x86-64, a 4000-pixel flat RGB PNG to PPM takes 44% fewer, the photo 13% fewer, and an RGBA image with Paeth rows 37% fewer; the output is unchanged.
- Everything stored with deflate reads faster (PNG, PDF, Word, Excel, OpenDocument, EPUB, TIFF, icons): a block's tables are built in a fraction of the work and are no longer allocated and zeroed for every stream, streams under 4 KB take the fast decoding loop, and a match decodes from one table entry and copies sixteen bytes at a time. In instructions on x86-64, a 3.2 MB PDF of 14,400 small streams to text takes 50% fewer, a stream under 4 KB inflates in 3.6 to 6 times fewer, and PNG decoding takes a further 4 to 20% fewer (a 4000-pixel photo to PPM 25% fewer than 1.1.2 in all); the output is unchanged.
- PDF to text, Markdown, HTML, and Word does less work per page: an object kept in an object stream is copied alone, not with every other object of its stream, a font dictionary written in a page's resources is read where it is at each font change, a standard font's widths are looked up once per font, and a line's length is no longer counted at every glyph. A 300-page report rewritten by Ghostscript reads in 24% fewer instructions and 44% fewer allocations, one from our own writer in 13% and 55% fewer; the output is unchanged.
- Excel to CSV, TSV, and JSON no longer holds the worksheet inflated, nor a separate string for every shared string and every cell: the sheet and the string table are read a piece at a time as they inflate. A 42 MB workbook of a million rows (278 MB of sheet, two million shared strings) converts to CSV at an 86 MB peak, from 416 MB, in 16% fewer instructions and 8 million allocations instead of 34 million; to JSON at 287 MB, from 485. The output is unchanged. A workbook whose sheet part is damaged fails with the same error after the rows before the damage were read, where it failed before any: an output file is removed as for every failed conversion, and standard output has those rows by then.
- A conversion with PDF at one end and a document or text at the other no longer builds the table of image converters before it starts: a one-page PDF to text runs 0.67 million instructions where it ran 2.74 million, in 131 allocations instead of 956. `check`, `formats`, `paths`, `version`, and `help` no longer start a thread to run on.
- A document of very many tables converts to JSON or to a workbook in time that grows with the tables, not with their square: each table's name was compared with every earlier one. A Markdown file of 100,000 small tables converts to JSON in 2.3 billion instructions where it took 544 billion, one of 25,000 to XLSX in 4.4 billion where it took 178 billion. Names and their numbering are unchanged.
- Lossless WebP is written faster, and every file is byte for byte what it was at each `--effort`. A large image is worked on every core (the predictor search, the residuals, and both coding passes), and one core does less: 174 instructions a pixel from 216 on a 16-megapixel photograph, 2 from 43 on a flat image of few colors (a row equal to the row above is indexed and packed once, and runs are compared eight pixels at a time). Alternated on a busy 24-thread machine, that photograph took 214 ms from PNG where it took 516, and 119 ms from PPM where it took 390; the flat image 85 ms where it took 125. `--effort max` still chooses its predictors on one core. Peak memory is unchanged.
- Markdown takes about 40% less memory to read: a 74 MB document of headings, lists, code, and tables converts to HTML at a 189 MB peak, from 308 MB. A block is 36 bytes instead of 56 and a line 12 instead of 24, a table's rows are split into cells as they are written instead of being held, and a line of paragraph text is no longer tried as every kind of block. The output is unchanged.
- A Markdown document with thousands of footnotes converts to HTML and to text in time proportional to their number; each reference used to search every footnote before it (5,000 footnotes were 9% of a conversion).
- Reading any text document (Markdown, HTML, plain text) is a little faster: the check for ISO-2022-JP escapes looks for the escape byte a word at a time (4% of a Markdown to HTML conversion).
- Markdown is read faster, to every output: a line of a table or of a fenced code block under the document goes straight to its block, a block start is scanned once instead of twice, a table's rows are split eight bytes at a step, inline nodes own nothing (their strings and link targets are kept beside them, so a block's nodes are dropped without a look at each), plain text between inline markers is classed four bytes at a step, and a text node that ends before the first possible autolink is not scanned for one. The output is unchanged.
- A large Markdown table takes less than half the memory to convert: a table of a million rows (81 MB) goes to CSV at a 96 MB peak, from 226 MB, and to HTML at 97 MB, from 227 MB.
- Plain text is written without an allocation for each list item, table cell, and link: Markdown to text does 7% less work on a markup-dense document, and a table of a million rows converts at a 288 MB peak, from 722 MB.
- HTML is written a little faster: escaping tests `<` with `>` and `"` with `&` in one step each, and heading tags are no longer formatted.
- Together these take 29% of the work (instructions executed) out of converting a 74 MB markup-dense Markdown document to HTML and 32% to text, and 29% and 30% for 57 MB of prose (`DOCS/benchmarks/markdown-html.md`, `markdown-text.md`).
- Deflate's default level compresses further, so every deflated output is smaller at the default effort: PNG 4.8% over 24 screenshots, graphics, icons, and photographs (1 to 10% each, a noise photograph unchanged), and across the test fixtures PNG and TIFF 4.6 and 4.8%, PDF 4.1%, ICO 2.6%, DOCX, ODT, and ODS 4.2%, XLSX 5.8%, EPUB 7.8%. The chain walk is 32 to 64 positions (it was 2 where matches were short), longer where matches are long; a held match under eight bytes is searched past, except where matches run long (a worksheet's XML was 10% larger for it); and an input of up to 16 KiB (a small part of a document, a small icon) is parsed greedily as well and the smaller kept, which is most of the gain on documents. After the cuts below this leaves deflate at 9% more instructions than 1.1.2 on the 24 images, a sixth fewer than zlib-ng's level 6, whose output there is still 1.8% smaller. `--effort max` is 1.6% smaller on the same images.
- PNG output is compressed on several threads, to the same bytes: the rows are deflated in 256 KiB parts that share nothing, so up to eight are gathered and compressed at once (6 MB more memory at the peak: 11 MB for a large image where it was 5). A 3940 by 2160 graphic is written in 177 ms where it took 334, a 1080p screenshot in 47 where it took 80, on a machine busy with other work; an image under 256 KiB of pixels (an icon) is one part and takes what it did. The images in a PDF are compressed the same way. The WebAssembly build has no threads and writes each part as it fills, as before.
- The PNG writer filters a row in fewer passes, to the same bytes: a row that keeps the last trial's filter (three in four) is filtered straight into the output and no longer summed, and a chunk's CRC-32 is taken over its bytes where they lie instead of over a copy. 3.4% fewer instructions over 24 images to PNG (0.4 to 7.4% each).
- Deflate writes the same bytes with less work, so every compressed output (PNG, TIFF, PDF, ICO, DOCX, XLSX, ODF, EPUB) is written faster and none changes by a byte: 22% fewer instructions over 24 screenshots, graphics, icons, and photographs at the default effort (10 to 58% each; a noise photograph's deflate takes less than half), 10% at fast, 34% at max. A block is kept as its matches alone and its literals read from the input, where every symbol was stored and read three times; the chain walk tests a candidate with one word; the chains are indexed in half the instructions.

### Fixed

- Writing QOI no longer crashes on an image with transparency where one row ends in a run of equal pixels and the next row's pixels each bring a new alpha value: the row's buffer had no room for the byte that ends the run. An image one pixel wide needed only three such pixels.
- A document no longer crashes on its way to Markdown, HTML, or plain text when a run of its text holds a non-breaking space, an ideographic space, or any other space wider than one byte, and a web or email address after it: the address was looked for a byte or two before where it starts. From Word, OpenDocument, RTF, EPUB, and Pages alike.

## [1.1.2] - 2026-12-07

### Fixed

- A Pages document with more than about 680 MB of pictures or movies converts instead of failing with "expands past the 2 GiB limit": the media was read three times, and each read counted against the limit. Media is now read once and no longer copied unless the output uses it: a 316 MB document with 300 MB of unused media converts to text at a 306 MB peak, from 606 MB.
- Markdown to CSV or TSV takes a third of the memory on a large table: since 0.27.0 every table's rows were gathered before the first was written. A 74 MB table of a million rows went from 665 MB to 221 MB; the output is unchanged, and a document with several tables still gives a file per table.
- XML in Shift_JIS, EUC-JP, or ISO-2022-JP converts to YAML and TOML as it already did to JSON; it was refused with "invalid UTF-8".
- JSON to TOML refuses a root that is not an object in the same words as YAML and XML to TOML ("a TOML document is a table; the input is an array").
- A Word, Excel, OpenDocument, or EPUB file whose XML ends inside a tag or a CDATA section no longer crashes: the part reads up to where it was cut.
- An EPUB whose cover image has an empty `href`, or one that names no file, no longer crashes; the book reads without a cover.
- CSV or TSV to JSON (and any path through it) no longer holds 64 KB of memory per column: a 100 KB line of commas took 415 MB and now takes 16 MB.
- HEIC files that crashed the reader are refused with an error: a box inside the metadata whose 64-bit size wraps around, a conformance window that leaves no picture (some outputs were written with zero pixels or zero bytes), a slice that names other parameter sets than the picture's first, PCM samples past the end of the slice data, and a grid with a row or column of tiles outside its canvas.
- JPEG files that crashed the reader are refused with an error: sampling factors that do not divide the largest (libjpeg refuses them too), a scan that lists no component or one component twice, and a component whose quantization table is never defined. A scan after a complete baseline image is refused as well; the picture was written twice into one BMP, TGA, or QOI.
- A WebP whose RIFF size is under 4 no longer crashes; it is refused as empty.
- A tiled TIFF under 8 bits is refused as not supported instead of crashing.
- A BMP whose channel mask is all 32 bits no longer crashes (a division by zero).
- Every image reader's rows now pass one check on their way to the writer: an image of no pixels, an image that starts twice, a row of the wrong length, and rows past or short of the height are refused as a damaged file, whichever reader lets them through.

### Changed

- The twelve pairs between JSON, TOML, YAML, and XML share one reader and one writer per format (`src/converters/hub.rs`), so a fix to one reaches every target; the six JSON pair files are gone and the binary is 7 KB smaller.

## [1.1.1] - 2026-12-07

### Fixed

- A bare email address after non-ASCII text in Markdown no longer crashes the converter.
- A closing `-->` of an HTML comment no longer shows in the output.
- Text in a table nested inside a table cell is kept in Markdown, HTML, and plain text output; it flowed nowhere before.
- Word symbol characters (`w:sym`) in the Symbol and Wingdings fonts come out as the character they draw (alpha, a check mark, an arrow) instead of the wrong letter.
- A number in an ODS cell with the Text format reads as its value, not as an empty cell.
- Excel to ODS keeps cells stored as text as text (`1.50`, `1e5`, long digit strings were turned into numbers), and elapsed times past a day (`[h]:mm:ss`) stay durations.
- JSON, YAML, or TOML to XML whose one root member is an array writes one `<root>` element, with the warning, instead of several roots or none.
- Control characters XML 1.0 cannot carry no longer corrupt files: Excel files write them as `_xHHHH_` (and read those escapes back), and ODS, XML, and the other XML-based writers drop them and report a loss.
- Excel reading: a time within half a second of midnight no longer shows the wrong day or `24:00:00`; elapsed-time formats (`[h]:mm:ss`) read as `30:05:00`, not as a date in 1900; a worksheet whose elements carry a namespace prefix reads instead of coming out empty.
- Blank or repeated header cells in CSV, TSV, or Excel make unique JSON keys (`column_3`, `name_2`) and report a loss, instead of objects with duplicate keys.
- BMP files with a V4 or V5 header and no bit-fields compression read as the picture (they came out black), and a 16-bit BMP's alpha mask (ARGB4444, ARGB1555) is kept.
- EUC-KR and GBK text is refused as before instead of being misread as Japanese EUC-JP: legacy text now counts as Japanese only when it carries kana. Japanese written entirely in kanji, with no kana, is refused too (`DOCS/LANGUAGES.md`).
- ISO-2022-JP is decoded in text, Markdown, HTML, and CSV (it is 7-bit, so it was read as the raw escape codes).
- PDFs made by Adobe's tools (Acrobat PDFMaker, InDesign, the Adobe PDF Library) read in full. Their one-byte fonts state a two-byte code space in the ToUnicode map, and most of their text was silently dropped (40 to 97% of the words on Adobe's own sample files).
- Reading a PDF takes a fraction of the memory and less time: each compressed stream was given a zeroed buffer sized for the worst compression ratio (8 MB for a 5 KB page). A 1,390-page PDF to text went from 234 MB and 1.64 s to 23 MB and 0.94 s.
- Ligatures and Indic or Thai clusters that a PDF draws as several glyphs under one `/ActualText` (LibreOffice, Quartz) no longer read with a false space inside the word (`offic e`, `कृ पया`).
- Bullets, arrows, and math symbols in PDFs made by pdfTeX (every LaTeX document) read: a font with no `/Encoding` and no ToUnicode map is read through the encoding built into its embedded Type 1 or Type 1C program. They were dropped, so LaTeX lists read as plain lines.
- PDF to Markdown, HTML, or Word keeps paragraphs and lists apart. On a page of short paragraphs or list items (LibreOffice's lists with paragraph spacing) every paragraph and item ran into one, and a list set right under a paragraph line joined it; text output had no blank lines between those paragraphs either.
- Tables in PDFs written from Markdown, HTML, Word, and other documents no longer lose text off the page. A row taller than a page breaks across pages between its lines (a long cell lost everything below the first page); a table wider than the text area narrows its columns and breaks long words by characters, and one with too many columns for that is set as lines of text with its cells between bars (columns past the right edge were lost).
- Deeply nested input no longer crashes: JSON, JSON Lines, YAML, TOML, and XML nested more than 256 levels are refused with "nested more than 256 levels deep"; Markdown block quotes and lists past 256 levels stay text and emphasis past 256 levels keeps its text without the nesting; tables and text boxes in Word and blocks and spans in OpenDocument past 256 levels are skipped. Each crashed with a stack overflow from a few kilobytes of input, and the browser module from fewer still.
- A YAML file whose aliases expand exponentially (a "billion laughs") is refused once the copies pass 128 MiB, instead of using all memory.
- PDFs with a stream whose `/Length` or object stream refers back to itself, an Indexed color space over itself, a cross-reference stream with bad `/W` widths, an object stream with a huge `/N`, predictor parameters that overflow, an image with a huge `/Width` or `/Height`, or an offset past the end of the file no longer crash; decoded streams stop at 512 MiB (Flate, LZW, and RunLength alike, every filter stage counted).
- A self-referencing or mutually referencing footnote no longer crashes the RTF and ODT writers; the inner reference is written as a mark (RTF) or left out (ODT).
- Counts from a file can no longer size memory without bound: Word's `w:gridSpan` and `w:gridBefore` (63 at most), list levels past 8, and chart point indices (32,000); Excel cell columns and rows past `XFD1048576`, and style indices the workbook does not define (Excel to Numbers crashed); OpenDocument `text:s` spaces and cell spans (1,024), and copies of repeated table rows and cells; an ODS sheet whose repeats multiply past 134 million cells is refused; Pages and Numbers tables declared larger than they hold; RTF `\itap` table depth (64).
- Numbers files with a number format of huge digit widths no longer crash.
- A list numbered with letters or Roman numerals past 780 and 3,999 numbers in decimal (as Word does), instead of writing gigabytes of label text from a huge start value.
- A Word "Quote" paragraph with a huge indent opens at most 16 block quotes, instead of millions.
- Ragged Markdown tables stop padding short rows after 524,288 invented cells (cmark-gfm's cap), and HTML `colspan` and `rowspan` filler cells stop at the same count; a 132 KB table had become 879 MB of HTML.
- ZIP-based formats (Word, Excel, OpenDocument, EPUB, Pages, Numbers) refuse entries that together inflate past 2 GiB, and a ZIP64 size near 2^64 no longer aborts; iWork streams stop at 512 MiB of Snappy output.
- Images: a PNG, BMP, JPEG, TIFF, Netpbm, QOI, TGA, or WebP animation canvas wider or taller than 1,048,576 pixels, or over 2 GiB as 8-bit RGBA, is refused before anything is allocated (PNG row buffers took gigabytes from 69 bytes; Netpbm, QOI, TGA, and TIFF counted pixels, not bytes); a progressive JPEG whose coefficients would pass 2 GiB, a TIFF strip or tile larger than that, and a HEIC grid whose tiles are not coded pictures (one naming itself crashed) are refused.
- Conversions run on an 8 MiB stack on every platform (Windows gave the main thread 1 MiB), so the nesting limits hold the same everywhere.
- The browser module recovers from a trap: a conversion that exhausts the engine's stack or memory returns `failed` with `crashed: true`, the instance is replaced, and later conversions work (one trap broke every later call until the page reloaded).

### Changed

- The binary size budget is 5,840,000 bytes (from 5,780,000) for the November audit fixes: the PDF reader fixes, the shared hostile-input limits, and the quick fixes bring CI's Linux build to 5,809,464 bytes; the WebAssembly module is 3,114,872 (budget unchanged at 3,140,000).

## [1.1.0] - 2026-10-31

### Added

- Japanese in the legacy encodings reads everywhere. Plain text, Markdown, and HTML in Shift_JIS, EUC-JP, or ISO-2022-JP (an HTML `charset` or XML `encoding` is followed; otherwise the encoding is detected), CSV and TSV in Shift_JIS (as Excel saves a Japanese CSV) or EUC-JP, decoded as they stream, and XML declaring Shift_JIS. Detection takes bytes for Japanese only when they read as Japanese does (common kana and kanji), so a Western file is still refused with an error rather than turned into kanji. Word's RTF with Japanese as Shift_JIS byte pairs (`\ansicpg932`, `\fcharset128`) reads in full; it read as replacement characters before.
- PDFs embed the fonts CJK systems ship: CID-keyed CFF OpenType (Hiragino on the Mac, Noto Sans CJK and Source Han Sans on Linux), subset to the glyphs and subroutines used (a Japanese page with Noto Sans CJK is 264 KB from a 16 MB font). Japanese text prefers a Japanese font (Hiragino, Noto Sans CJK, Yu Gothic, Meiryo, MS Gothic) over the broad fallbacks such as Arial Unicode. `--font` takes a CID-keyed CFF font too.
- Japanese in PDFs breaks lines between characters with the kinsoku rules: no line starts with closing brackets, punctuation, small kana, or the long-vowel mark, and none ends with an opening bracket.
- `DOCS/LANGUAGES.md`: which scripts each path handles (text and documents, legacy encodings, PDF to text, text to PDF) and what is not yet supported, linked from the README and `FORMATS.md`.

## [1.0.1] - 2026-10-30

### Fixed

- Japanese text in PDFs reads in full. A PDF made on a Mac (Hiragino and the other Japanese fonts the Mac embeds without a ToUnicode map) read as almost nothing, and one using the standard Japanese CMaps (`UniJIS-UCS2-H`, Shift_JIS `90ms-RKSJ-H`, `EUC-H`) read as nothing; both now read as poppler and PyMuPDF read them. A composite font is read through its own encoding: its CIDs through Adobe-Japan1 when the font is in that collection, the Unicode CMaps (for Chinese and Korean too) as Unicode, and the Shift_JIS, EUC-JP, and JIS CMaps decoded as browsers decode them. Kangxi radicals that a ToUnicode map gives for ideographs (Chrome's PDFs) read as the ideographs.
- Vertical Japanese reads by column, right to left: text in a vertical (`-V`) font, and characters the Mac sets one under another down a column, which read one character per line before (as they do in PyMuPDF).
- Marked content with `/ActualText` reads as that text, as viewers copy it: LibreOffice's PDFs of Japanese without a Japanese font read as one repeated character before.
- Japanese lines that wrap within a paragraph join without a space when a PDF becomes Markdown, Word, HTML, or another document.

### Changed

- The Japanese tables (Adobe-Japan1 CIDs, JIS X 0208, radical equivalents) add 100,768 bytes to the binary on CI's Linux build (5,696,960) and 97,509 to the WebAssembly module (3,048,980); the binary's size budget rises from 5.62 to 5.78 MB.

## [1.0.0] - 2026-10-21

### Changed

- Every conversion starts in less memory: the converters' names, formats, and fidelity are a table fixed when the binary is built, so planning runs none of their code, and the 195 image pairs are built only when an image is at one end. `sublime check z64 v64` holds 1.95 MB (was 2.24), a 40 MB N64 ROM converts in 2.42 MB (was 2.66). Sizes barely move: on CI's Linux build the binary is 5,596,192 bytes (was 5,592,448) and the WebAssembly module 2,951,471 (was 2,952,440).

## [0.33.0] - 2026-10-20

### Added

- N64 ROMs between their three byte orders: big-endian `.z64`, byte-swapped `.v64`, and little-endian `.n64`, each to the other two, lossless. The order is read from the ROM's header, not its name, so a byte-swapped ROM saved as `.z64` comes out right (and `sublime convert game.z64 fixed.z64` repairs it), with a warning saying what the file really was. Checked on a 40 MB No-Intro dump: round trips come back to its SHA-1, and the output is byte-identical to ucon64's, `n64romconvert`'s, and `dd conv=swab`'s. Benchmark pair `z64-v64`: 1.2 to 1.35 times the speed of `dd`, 2.2 to 2.9 times `n64romconvert`, and 3 to 4.2 times ucon64; memory (2.6 MB) is a little over ucon64's and `dd`'s, the binary's startup floor. Notes in `DOCS/formats/n64.md`, numbers in `DOCS/benchmarks/z64-v64.md`.

### Changed

- A file whose content fails the signature of the format its extension names, and matches another format's, is read as that format, with a warning (it was read as named and failed, or stopped at "same format").

### Fixed

- Errors about a whole file no longer start with `line 0, column 0:`.

## [0.32.0] - 2026-10-20

### Added

- OpenDocument spreadsheets (`.ods`) both ways: every sheet reaches CSV, TSV, JSON, JSON Lines, Markdown (and every document format through it), Excel, and Numbers, and each of those reaches ODS. Cells show as LibreOffice shows them to an English reader: number, percent, currency, scientific, fraction, date, time, boolean, conditional, and text formats, a document language's built-in dates in English's, a format in its own language as the file holds it, formula errors by their English names. Excel and Numbers get each value typed with its number format (ODS data styles and Excel codes map both ways, `?` digits and language tags included) and merged cells. Against LibreOffice's own CSV export, 99.65% of cells outside formulas match on its 297 test spreadsheets and 99.999% of 12.2 million on 35 held-out government spreadsheets; every CSV written as ODS reads back the same in LibreOffice. `content.xml` is read four megabytes at a time in one pass, so a 15 MB spreadsheet holding 710 MB of XML reads its first sheet in 0.7 s at 40 MB. Benchmark pair `ods-csv` passes every line against calamine and LibreOffice. Notes in `DOCS/formats/ods.md`, numbers in `DOCS/benchmarks/ods-csv.md`.

### Fixed

- An Excel number stored with more than fifteen significant digits stays a number when it reaches ODS.

## [0.31.0] - 2026-10-14

### Fixed

- Word files from Google Docs lost every heading: their heading styles name the level (`heading 2`) without stating it, which Word reads as the level and now Sublime does too, so their headings reach Markdown, HTML, ODT, EPUB, and every other format.

- HTML read with a space before an inline element's end (`<b>bold, </b><i>italic</i>`) ran the words together; merged table cells (`colspan`, `rowspan`) shifted the cells beside them; and a picture in an SVG frame was dropped. All three now read as a browser shows them.

- Word files whose styles hold an empty `<w:pPr />`, `<w:rPr />`, or `<w:tblStylePr />` (pandoc's and Apple's exports write them) misread the styles after it: pandoc's Heading 1 read as plain text. A table sized as a share of the page (`w:tblW` of type `pct`, as pandoc writes every table) is now laid out to that width instead of its narrower grid.

### Changed

- HEIC encoding at the default effort is faster than x265 (`heif-enc`) on large photographs and still smaller at equal quality: balanced takes what fast was (0.8 to 1.6% more bytes than max on held-out photographs, 0.7 to 2.4% fewer than x265), and fast cuts deeper (a quarter faster than x265, smaller but for a tie at SSIM). Small pictures keep the full search at the default. 8% less work at every effort for the same bytes (the mode pass, rate tables, and RDOQ's first pass rebuilt nothing per block they could keep; chroma's references are built once per CU).

### Added

- EPUB both ways, to and from every document format (Word, Pages, RTF, ODT, Markdown, HTML, text, and PDF). Books are written as EPUB 3 with an EPUB 2 table of contents: chapters at page breaks and top headings, named styles as CSS in `em`, notes as pop-up footnotes, tables with merged cells, pictures, MathML equations, and embedded fonts; every book from 110 Word files passes epubcheck (pandoc's fail on 103, 58 of them for more than the missing title it writes without `--metadata title`). Books are read in spine order with their cover, pictures, and notes, including endnotes in a file of their own, which pandoc leaves as text; on 11 held-out books, every note and picture of all 11 reaches Word (pandoc: 8 and 8). HTML input reads EPUB and pandoc notes too. Benchmark pair `epub-docx` passes every line against pandoc, at 47 to 413 times its speed. Notes in `DOCS/formats/epub.md`, numbers in `DOCS/benchmarks/epub-docx.md`.

- OpenDocument Text (`.odt`) both ways, to and from every document format (Word, Pages, RTF, Markdown, HTML, text, and PDF): styles, run and paragraph formatting, lists with their restarts, tables with merged cells, sections with page setup, columns, headers, and footers, page colour, links, page fields, footnotes, comment threads, tracked changes, pictures, text boxes, formulas (MathML), and embedded fonts. On 89 Word documents rendered by LibreOffice, Word -> ODT matches the reference page count on 82 (pandoc 55) at word recall 0.957 (pandoc 0.840), and LibreOffice's ODT -> Word on 76 (pandoc 53) at 0.974 (pandoc 0.887). Benchmark pair `odt-docx` passes every line against pandoc, at 77 to 122 times its speed (`DOCS/benchmarks/odt-docx.md`); notes in `DOCS/formats/odt.md`.

- Embedded fonts carry through the document model: Word's (`w:embedRegular` and its kin, de-obfuscated) are read and written back, and reach ODT, so a Google Docs export keeps its typeface in LibreOffice.

- `--effort max` for every deflate writer: PNG (6 to 10% smaller on graphics and screenshots), TIFF (10% on a stock photograph), ICO, PDF (2.5 to 3%), Word (39 to 40% on long documents), and Excel (29 to 30% on large sheets), at 1.3 to 8 times the time; each part deflated three ways and the smallest kept, so max is never larger. `--effort fast` is the same as balanced for these (deflate's default is near the fast end already). Balanced output is unchanged byte for byte.

### Changed

- The Pages and Numbers readers hold large tables in less memory: a Pages document's streams are read twice instead of held decompressed together, tables' data lists and rows are kept as bytes until read, and a row's legacy copy of its cells is skipped. A Pages document of 100,000 table rows to Excel peaks at 1.8 GB instead of 2.2 (Numbers to CSV: 43 MB instead of 53 on numbers-parser's largest test document).

- Numbers -> Excel is its own benchmark pair, `numbers-xlsx` (`DOCS/benchmarks/numbers-xlsx.md`), split out of `numbers-csv` and rerun at 0.27.1 with typed dates and booleans: every line passes (144 to 146 MB/s of input plus uncompressed output at 127 to 147 MB, against numbers-parser with openpyxl's 2.3 to 2.4 at 4.2 GB).

## [0.30.0] - 2026-10-10

### Added

- `--effort fast|balanced|max`, one scale for every writer that trades work for size at the same fidelity (balanced by default). HEIC: fast matches x265's speed on 12-megapixel photographs and is still smaller than it on held-out photographs; max is the full search; balanced searches small pictures in full and large ones in 58% of max's work for 0.5 to 0.9% more bytes. WebP lossless: its three predictor searches. In the browser too: `sublime.convert(bytes, from, to, { quality, effort, ... })`.

- Every format declares the options it honours when read and when written; `sublime formats`, `sublime check`, and `DOCS/FORMATS.md` list them, and a flag a conversion does not use is warned about (refused under `--strict`) instead of silently ignored.

- HEIC write, natively: an HEVC intra encoder and HEIF writer written here, from every image format, at `--quality` (50 by default, as `heif-enc`), with alpha, the colour profile, and Exif; 16-bit sources at 10 bits, and a JPEG's own YCbCr taken as it is. Against libheif's `heif-enc` (x265, slow preset), smaller at equal quality by every measure on real and held-out photographs (1 to 2.5%) and on the Kodak photographs by PSNR and SSIM (not SSIMULACRA2, +1.0%); at `--effort fast` as fast as it on 12-megapixel photographs; a fifth to a quarter of its memory; against Apple's hardware `sips`, 12 to 17% smaller. Read back by libheif, `sips`, and Quick Look. Notes in `DOCS/formats/heic.md`, numbers in `DOCS/benchmarks/png-heic.md`.

- HEIC read, natively: an HEVC still-picture decoder and HEIF parser written here, bit-exact with libheif on Apple's and x265's files (grids, odd sizes, 10-bit, 4:4:4, alpha), to every image format and PDF. Crop, rotation, mirroring, and alpha are applied, and the colour profile and Exif carried into PNG and JPEG. Chroma is interpolated rather than repeated, closer to the original than libheif or `sips`; grid tiles decode in parallel (Apple's 6016-pixel wallpaper to JPEG in 0.3 s against libheif's 1.4). Notes in `DOCS/formats/heic.md`.

- HEIC decoding beats libheif everywhere it is measured (`DOCS/benchmarks/heic-png.md`): to PNG 8 to 34 times faster, to JPEG 2.8 to 10 times, at 15 to 57% of its memory; grids stream by bands of tiles, and JPEG output takes the picture's own YCbCr. Bit-exact with libheif on 41 reference files; where three multi-slice streams differ, libde265 is wrong and Apple's decoder agrees with ours.

- A single HEIC picture's wavefront rows decode on every core, and so do its loop filters and a megapixel JPEG's bands (restart intervals, decoded pixels unchanged): the 4000-pixel quality-50 photo to JPEG in 0.09 s, against libheif's 0.87 and Apple's hardware `sips` at 0.16.

- HEIC to JPEG and PNG in a fraction of the memory, and faster: a single picture streams by bands as its rows decode (the loop filters on a thread of their own), a file is read an item at a time instead of whole, and a grid hands each row of tiles on as soon as it is in. Against Apple's hardware `sips`, ahead in speed and memory on every measured line but the 36-megapixel stock grid to JPEG; the 4000-pixel quality-50 photo to JPEG in 0.08 s and 20 MB (libheif: 0.85 s, 67 MB; `sips`: 0.16 s, 33 MB).

- 16-bit images stay 16-bit: 10-bit HEIC, 16-bit PNG and TIFF, and Netpbm over 8 bits go to PNG, TIFF, and Netpbm at 16 bits (16-bit PNG to PAM and back is identical) instead of losing their low byte.

- JPEGs come out upright: the Exif orientation is applied (all eight, as Quick Look shows them), in PDF by the drawing so the JPEG stays embedded unchanged, and the ICC profile and Exif are carried into PNG and JPEG output.

- Pictures in documents written to PDF: Word, Pages, and RTF pictures at the size the document shows each, Markdown and HTML pictures by path from the input's folder or by `data:` URI; JPEGs embedded unchanged, other formats deflated with their alpha. A picture not found, unreadable (GIF), in a table, or by web address keeps its alt text.

- Semicolon and pipe CSV: a CSV input's delimiter is read from its first records (a European spreadsheet's semicolon export, decimal commas and all, reads as semicolons), and `--delimiter` sets the one read and written (`;`, `|`, `tab`). Notes in `DOCS/formats/csv.md`.

### Changed

- Breaking: lossless WebP takes `--effort`, not `--quality` (which now does nothing for WebP and warns).

- `DOCS/FORMATS.md` keeps the formats and the map; every converter and every path, with what each loses, move to their own `DOCS/CONVERSIONS.md` (`sublime paths --conversions`), so the formats page stays short as the paths grow.
- JPEG output holds a band's 4:2:0 chroma, not its RGB, until the band encodes (256 to 96 KB a band of a 4000-pixel image); the bytes are unchanged.

### Fixed

- An input read whole was read into a buffer grown by doubling, up to twice the file and a copy; the file's length sizes it now.
- The CSV reader only ever split on commas and tabs; any other delimiter now works.
- An invalid value for `--page`, `--quality`, or `--jobs` said "expected human or json"; each flag now names what it takes.

## [0.29.0] - 2026-10-08

### Added

- Numbers categorised tables read as Numbers shows them: a row per category above its rows, labelled with the group's text, number, date (by year, quarter, week, month, day, or weekday), or `Is “Column”` / `Not “Column”`, nested categories in turn, and hidden columns left out. Every categorised table of numbers-parser's test documents matches Numbers' own export.

- Numbers to Excel keeps merged cells, and Numbers and Pages tables read merges from every place Numbers keeps them (the merge owner's formulas, the calculation engine's dependencies, and an older document's merge region map): every merged range numbers-parser reads in its 11 test documents that have them, from 2 before.

- Numbers pivot tables read as Numbers shows them: rows and columns in the view's order, with the grand total row and column from the table's summary (72 of 79 test documents exact against Numbers' export, from 70; through Excel 65, from 63).
- Excel to Numbers keeps each cell's number format where Numbers has the same (decimals with separators and red or parenthesised negatives, currency by symbol or locale, percent, scientific, fractions, and date and time patterns) and the sheet's merged cells; formats Numbers' built-in ones cannot say (padding, optional decimals, scaling, elapsed time) leave the value unformatted. The Excel reader gives each cell's format code and the sheet's merges (`Workbook::read_sheet`), and the Numbers reader a table's merges (`WorkbookReader::merges`).

### Changed

- Numbers cells: a cell naming both a number and a currency format shows the one its record says it shows (a percentage was shown as currency), and a rich text cell that ends in a line break keeps it. Against Numbers' own export of 79 test documents: 75 exact, 99.9% of cells (from 72 and 98.8%); through Excel 67, 99.8%.

- The Numbers writer's large tables take about half the memory and a sixth less space: every row in wide offsets with Numbers' placeholder in its legacy fields (as Numbers writes its own large tables) instead of a second copy of its records, repeated records run together in one tree entry, and source rows held in one text buffer. 300,000 rows of four columns peak at about 175 MB (from 350) in a 19.8 MB document (from 23); 1,000,000 rows at about 500 MB (from 900), 2.1 s (from 2.8), 70 MB (from 81), and open in Numbers with an export identical to the source. A table past Numbers' 1,000,000 rows or 1,000 columns is written with a warning.

- Numbers cells: the narrow no-break space before AM and PM is for a formula's result under Numbers' automatic format only, as Numbers shows it; a time format the cell chose keeps its space (70 of 79 test documents exact against Numbers' export, from 69).
- The Numbers writer lays out tables past 65,535 rows as Numbers does (no multiple-choice list, the row tile tree, the next row strip id): all 79 rewritten test documents now open in Numbers with no repair or upgrade, and so does a 300,000-row table.
- The Numbers writer holds a table's cells compactly, encodes large tables' repeated records as it builds them, and sizes each row's offset array to the table: 300,000 rows of four columns write at about 350 MB peak instead of 933, in 0.6 s instead of 0.8, to a document of 23 MB instead of 39.

## [0.28.0] - 2026-10-06

### Added

- Writing Apple Numbers: `csv-to-numbers`, `tsv-to-numbers`, `xlsx-to-numbers` (a sheet per worksheet), `json-to-numbers` (a sheet per table), and `markdown-to-numbers` (a document's tables as tables of one sheet, named after their headings; Word, Pages, HTML, RTF, and PDF through it). Cells are typed by their text under the workbook writer's read-back rule (numbers as decimal128, ISO dates as dates shown as written, `TRUE` and `FALSE` as booleans). Built from a blank document Numbers saved, its table and sheet cloned for more; checked in Numbers itself (`scripts/numbers-check/write.sh`): 78 of 79 rewritten test documents open with no repair, upgrade, or assertion and export what we read, none crash.
- Numbers cells as Numbers shows them in text outputs: number, currency, percent, scientific, fraction, base, date, duration, checkbox, rating, and custom formats with their padding and conditions (`src/io/pages/format.rs`). Against Numbers' own CSV export of 79 test documents: 69 exact and 98.8% of cells (from 45 and 96.7%), the rest categorised and pivot views and recalculated formulas (`scripts/numbers-check/check.sh`).
- Numbers to Excel as typed cells with the Excel number format that shows each as Numbers does (`XlsxWriter::write_cells`); through LibreOffice, 98.7% of cells as Numbers shows them.

## [0.27.1] - 2026-10-06

### Added

- Benchmark pair `pages-xlsx` (`DOCS/benchmarks/pages-xlsx.md`): Pages documents of tables into workbooks against the Pages goals. Every line fails (14 and 17 MB/s against 50; 2,231 and 736 MB against 64): the Pages reader decodes about fifty protobuf fields a table cell into its generic tree, which the text-only Pages pairs never measured. Recorded as found; the fix is next.
- `numbers -> xlsx` rows in the `numbers-csv` benchmark pair, against numbers-parser with openpyxl and LibreOffice: every line passes (165 to 169 MB/s of input plus uncompressed output on 200,000 rows at 130 to 146 MB, against 2.7 to 2.8 MB/s at 4.3 GB).

### Fixed

- The Numbers reader reads a tile holding more than 256 rows whole; it kept only a tile's first 256 rows, which only a writer other than Numbers produces (Sublime's Pages writer puts a whole table in one tile).

### Changed

- Tables written to Pages (and Numbers) past 256 rows are stored in tiles of 256 rows, listed in the row tile tree, as Numbers and Pages store them; they were one tile.
- The embedded Pages and Numbers templates are deflated (58 KB smaller binary).
- The binary size budget is raised 4.10 -> 4.30 MB and the WebAssembly budget 2.25 -> 2.40 MB for Numbers display formats and the Numbers writer (about 120 KB of the binary after the trims; the Linux binary measures 4.10 MB, the module 2.24 MB).
- Excel to JSON and Excel to Markdown share one converter, the Excel writer one cell writer, and the Numbers reader one non-generic row reader (13 KB smaller).
- The workbook writer types ISO 8601 dates, dates and times, and times as dates (shown in the same form: `yyyy-mm-dd`, `yyyy-mm-dd"T"hh:mm:ss`, `[hh]:mm:ss`) and `TRUE` and `FALSE` as booleans, under the rule it already kept for numbers: a cell is typed only when reading it back gives the same text. Dates and booleans from Excel and Numbers now reach Excel as dates and booleans instead of text, and CSV's ISO dates do too; locale dates, partial dates, and lowercase `true` stay text. About 4 KB of code; converting a CSV whose columns are half dates and booleans is 3 to 6% slower, others unchanged.
- Numbers dates with a time read as `2024-08-08T14:35:09` (the Excel reader's form) instead of `2024-08-08 14:35`.
- `DOCS/formats/xlsx.md` and `DOCS/STATE.md` no longer list one sheet per conversion as a limit (0.27.0 writes every sheet).

## [0.27.0] - 2026-10-06

### Added

- Workbooks whole. A many-part input (a workbook's sheets, a document's tables) into a format that holds one table writes a file per part, in a folder named after the output (`book.xlsx` -> `book.csv` writes `book/Sales.csv` and `book/Costs.csv`; one sheet is still one file), and into a format that holds several stays one file: `xlsx-to-json` (an object of arrays by sheet name; one sheet stays an array), `xlsx-to-markdown` (a table under a heading per sheet, so a workbook reaches Word, Pages, HTML, RTF, and PDF whole), `markdown-to-xlsx` (a sheet per table, so documents become workbooks), `json-to-xlsx` and `json-to-markdown` (an object of arrays as a sheet or table per member), and `markdown-tables-to-json` (a document's tables as one JSON). JSON whose root is an object of arrays converts to CSV and TSV as a file per member. Standard output takes the first part and reports the rest as a loss; the WebAssembly module returns several parts as one ZIP.
- Apple Numbers in (`numbers-to-csv`, `-tsv`, `-json`, `-markdown`, `-xlsx`, and every format those reach): a document's sheets and their tables read through the Pages table reader, each table a part named after its sheet (`Sheet - Table` when the sheet holds several), so a document into CSV is a folder of a CSV per table and into Excel a worksheet per table. `--sheet` picks a sheet, a table, or a table's number. On numbers-parser's 84 readable test documents, 99.6% of cells match the values numbers-parser reads (`scripts/numbers-check`). Tables are read a tile at a time straight to the writer.
- Benchmark pair `numbers-csv` against numbers-parser and LibreOffice: every line passes, at 28 to 75 times their speed and a seventh to a twenty-sixth of their memory (37 MB/s and 145 MB on 200,000 rows; `DOCS/benchmarks/numbers-csv.md`).
- iWork packages saved as folders: the command line reads a `.numbers` or `.pages` folder as one document (alone or among other inputs), and a zipped folder (its objects in an inner `Index.zip`) reads as the single-file form does.
- `Converter::splits` and `convert_parts`, `Parts` and `MemoryParts`, `Format::holds_one_part`, and `planner::execute_parts`: the library side of many-part outputs; the `parts_written` event reports the folder and its files (JSON log: `{"event":"parts_written","directory":...,"files":[...]}`).

### Changed

- `xlsx -> csv` and `xlsx -> tsv` write every sheet (each its own file), not only the first; `--sheet` still picks one. `markdown -> csv` and `-> tsv` (and every document through them) write every table, not only the first.
- The workbook writer writes empty cells as cells without a value, so trailing empty cells and empty rows survive a round trip.
- The binary size budget is raised 3.90 -> 4.10 MB for workbooks whole and Numbers (the new converters, the workbook walker, and package folders: about 130 KB of the Linux binary, which measures 3.91 MB); trimming the converters' shared code is a later pass.
- The Pages writer writes tables wider than 255 columns (it panicked past Pages' default column slots) and rows whose cells pass 64 KiB (with wide offsets, as Numbers writes them, where the offsets overflowed).
- A password-protected Pages or Numbers document is reported as such, instead of as an unreadable stream.
- iWork numbers far from 1 are written in scientific notation (`1.234E-300`), not as hundreds of digits, in tables of Pages documents too.
- The iWork package reader keeps LZFSE-compressed streams (`bvxn`, a shared document's operation log) as their bytes instead of failing on them, and the document scope skips the formula engine's cell records, reference and name tracking, and row and column identity maps, which no reader uses.

## [0.26.0] - 2026-10-06

### Added

- Rich Text Format both ways (`src/io/rtf`): RTF reads into the document model and the model writes RTF, so RTF reaches and is reached from Word, Pages, Markdown, HTML, and text (and PDF, out). Fonts and code pages (13 single-byte pages and Unicode escapes), styles, character and paragraph formatting, Word's and the older `\pn` lists, tables with merges, borders, shading, and nesting, sections with page setup and columns, headers and footers, links and page fields, footnotes, comments with replies, tracked changes, pictures with their alt text, text boxes and custom shape outlines, and the page colour. On 88 Word documents: Word -> RTF matches the reference's page count on 81 (LibreOffice's own RTF 81, Apple's `textutil` 65); RTF -> Word on 84 of LibreOffice's RTF (Apple 57) and 80 of macOS's (Apple 75).
- Benchmark pair `rtf-docx` against pandoc, both directions: every line passes, at 25 to 60 times pandoc's speed and a twentieth of its memory (`DOCS/benchmarks/rtf-docx.md`). The `pages-docx` pair records Word -> Pages for the first time, inside the shared goals (67 and 92 MB/s, 40 and 51 MB peak).
- `scripts/rtf-check`: the RTF <-> Word check against LibreOffice, the macOS text system, and Apple's `textutil`, for macOS; not run in CI.
- Letter spacing and character width scale in the document model, read and written in Word (`w:spacing`, `w:w`) and RTF (`\expndtw`, `\charscalex`).

### Changed

- Word output always has `settings.xml` (with Word's current compatibility mode): LibreOffice lays out a package without it by older rules, with wider gaps between paragraphs, so pages ran long.
- Word output's bullets are in the symbol fonts Word uses (Symbol, Wingdings); a bullet in no font was drawn in a fallback font whose taller lines lengthened every list.
- Word output makes the document's default paragraph style Word's default (`Normal`), so paragraphs that name no style keep its formatting.
- Word input reads a line-spacing rule without a value (`w:lineRule="auto"` alone, as Google Docs writes it) as single spacing, as LibreOffice does.
- The binary size budget is raised 3.60 -> 3.90 MB and the WebAssembly budget 2.00 -> 2.25 MB for RTF (the reader and writer: about 180 KB of the binary, 130 KB of the module; the Linux binary measures 3.78 MB).

## [0.25.0] - 2026-10-05

### Added

- `scripts/pages-check`: the harness that checks Word <-> Pages output in Pages itself (load-time repair logs, three-way renders against LibreOffice and Apple's own import and export, word recall), for macOS with Pages and LibreOffice; not run in CI.
- Apple Pages output: `src/io/pages/writer.rs` writes a `.pages` package by rewriting a template's body storage (a real document is the scaffolding, not a graph generated from nothing; see `DOCS/formats/pages.md`), setting the body text and one paragraph-style run per paragraph mapped to Pages' own named styles (Title, Heading, Body). Bold and italic runs point at the template's own character styles, since the bold/italic toggle alone does not render in Pages (its styles carry the weighted font) and the character-style table must start at offset 0 with the template's declared base style or Pages drops it whole. Bulleted and numbered lists reuse the template's live list styles (the theme's "Bullets"/"Numbered" instances, not the preset definitions, which do not render), with the nesting level and list-start number written to the paragraph-data tables and the referenced styles added to the storage's object references so the document scope keeps them. Tables reuse the template's own tables: Pages requires every table registered in the document's calculation engine (which cannot be synthesized), so the writer rewrites a template table's tile, string table, header buckets, and column/row UID map with the model table's cells and grid, and anchors it inline with a `U+FFFC` and a `table_attachment` entry; a document with more tables than the template carries flattens the extras. Links become clickable hyperlinks: the writer builds a `TSWP.HyperlinkFieldArchive` object per link range (added to `Index/Document.iwa`, which tolerates new objects unlike the stylesheet) carrying the target URL, and a `table_smartfield` attribute table (offset 0, gaps between links) anchors each one over its run, with the objects added to the storage's references so the document scope keeps them. Inline images reuse the template's own image the way tables reuse its table: the writer swaps the model image's bytes into the template's data files, rewrites the image's frame, original, and natural sizes (reading the picture's own pixel dimensions from its PNG or JPEG header when the source gave no size), recomputes the SHA-1 digest in the package metadata (Pages keys its asset cache by it, so a stale digest renders the template's original picture), and makes the drawable attachment inline so it anchors at a `U+FFFC`; a document with more images than the template carries flattens the extras. The character styles are now taken from the ones the template's own body uses (its live emphasis variations), not the stylesheet's like-named definitions, which open but do not render. Paths `markdown -> pages`, `text -> pages`, `html -> pages`, `docx -> pages`. Oracles in `src/io/pages/writer.rs` (a written document reads back through the document reader, bold, italic, lists, tables, links, and an image included); output opens in Pages 12, an exported PDF carries every link's URI action, and the image renders inline. The template (`style_template.pages`) is a Pages 12 document carrying the theme's named paragraph, character, and list styles, a reference table, and a reference image, with its picture bytes and preview thumbnails stripped, compiled in.
- Word <-> Apple Pages, mapped both ways and checked in Pages itself (no load-time repairs on the 64-document Word corpus; Pages -> Word against Apple's own Word export on 93 files): any number of tables with merges, per-edge borders, cell margins, vertical alignment, placement, and native lists in cells; paragraph borders, tabs, contextual spacing, page breaks before, paragraph-mark sizes; hidden, raised, struck, capitalised, and highlighted text; section columns (equal or unequal) and column breaks; inline, paragraph-anchored, page-anchored, header- and footer-repeated, and behind-text drawings with their wrap, preset or custom geometry, fills (see-through ones blended), outlines, and arrowheads; charts as native Word charts; images with their crops and PDF/metafile fallbacks; comments and their reply threads (overlapping ranges, as current Pages keeps them), footnotes and endnotes, tracked insertions and deletions with authors and dates; headers and footers with page-number frames, page numbering restarts, the page colour. Oracles in `tests/docx_document.rs` and the readers' and writers' unit tests.
- Fonts (`src/io/font`): a TrueType/OpenType reader (cmap 4 and 12, metrics, names) and a glyph subsetter for TrueType outlines, and discovery of the fonts installed on this machine (`src/io/font/system.rs`). PDFs written from documents set characters the standard fonts lack in an installed font that has them, subset and embedded with a ToUnicode map; `--font file.ttf` sets the body text in a given font. Nothing is bundled in the binary.
- PDF from Markdown, HTML, text, Word, and Pages (`src/io/pdf/compose.rs`): every reader's event stream set on Letter pages with one-inch margins in the base-14 Helvetica and Courier families (nothing embedded). Headings at three sizes, paragraphs broken first fit on the fonts' real widths, bullet and numbered lists with nesting, block quotes with a bar, code blocks on a gray band, tables with widths from their content, wrapped cells, alignment, and a grid, rules, links as URI annotations, footnotes, and the first heading as the title. A page is written as soon as it is full. Characters outside WinAnsi are set as `?` and reported; images show their alt text.

### Changed

- The binary size budget is raised 2.70 -> 3.60 MB and the WebAssembly budget 1.40 -> 2.00 MB for Word <-> Apple Pages (the Pages writer, about 300 KB of code on its own, its 83 KB template, and the Word and Pages readers' new mappings). The module measures 1.96 MB; the binary budget is set from the macOS build's growth with headroom, to be tightened to the Linux figure.
- The Pages writer draws its fresh identities without the clock or the process id on WebAssembly, where asking for either panics: the module's `csv -> pages` smoke check now converts.
- The binary size budget is raised 2.55 -> 2.70 MB and the WebAssembly budget 1.30 -> 1.40 MB for documents to PDF (the composer and five converters, about 62 KB) and the font reader that follows.

### Performance

- Word -> Pages takes linear time in the number of tables: objects are found by a remembered position (checked on every use) instead of a search of the package, and table copies are made in one pass. 400 tables take 0.22 s instead of 9.7, and 1000 tables 0.56 s instead of 111.
- Word -> Pages holds about half the memory: the body's character tables are kept encoded (about 6 bytes a row instead of 100), paragraph and run formats are stored once and referenced, the text is moved into the package rather than copied, streams are compressed a chunk at a time and written straight to the output, and big trees grow to their projected size instead of doubling. Prose peaks at 57 MB instead of 94, styled at 40 instead of 70 (macOS), inside the 64 MB every other Pages path meets. Tables still cost about 250 KB each.

## [0.24.0] - 2026-09-27

### Added

- PDF to text (`src/io/pdf/content.rs`, `font.rs`, `text.rs`): every page, or `--page N`, laid out as pdftotext lays it out; ToUnicode, the standard encodings with `/Differences`, Type0 Identity fonts, Type3, and the Core 14 widths (`scripts/gen-pdf-tables.py`). Matches pdftotext line for line on 14 fixtures, dehyphenation included.
- Benchmark pair `pdf-text` against pdftotext and the pdf-extract crate: every line passes (2.8x pdftotext on a 300-page report, 1.7x on 300 pages of base-14 text, under half its memory).
- PDF to Markdown, HTML, and Word (`src/io/pdf/markdown.rs`): headings from type size and weight (three levels by size and bold lines below them), bullet and numbered lists, paragraphs with hyphenated words joined, and page numbers dropped.

### Performance

- Small one-shot inflates (a PDF page's content streams, small ZIP parts) start from a slab a few times their size instead of a megabyte, build the packed literal table only for inputs of 4 KB and up, and no longer build packed copies of the distance and code-length tables, which nothing reads: a 300-page PDF of 14,400 small streams reads its text in 0.13 s instead of 0.61.

## [0.23.1] - 2026-09-27

### Performance

- A bottom-up BMP (the common kind) read from a file is read from its end a block of rows at a time instead of whole: `bmp -> png` on a 61 MB photo holds 5.6 MB instead of 66 and runs 2.6% ahead of the crates (it had slipped 1.4% behind in 0.23.0). Converter inputs that are files can now seek (`RewindableRead::seek_to`).
- The PNG writer's per-row calls are inlined again (0.23.0's shared `FilteredZlib` had lost it).

### Fixed

- Images to PDF: a page takes the image's physical size from the resolution it records (PNG, JPEG, TIFF, BMP), so a 300-dpi scan becomes a letter-sized page rather than one a point per pixel; images without one stay a point per pixel. Readers report resolution through `RowSink::density`.

### Changed

- The format map in `DOCS/FORMATS.md` (`sublime paths --markdown`) is readable at size: a graph shows only which formats convert directly, one plain line per pair. Under each graph a from-by-to grid gives every pair's fidelity as a shape (a filled circle lossless, a square half filled on the diagonal conditional, a hollow triangle lossy; `DOCS/map/`) and its number of steps.
- `DOCS/FORMATS.md` opens with the map, lists formats in a table per category, and escapes angle brackets in notes (a note's `<root>` no longer disappears on GitHub).

## [0.23.0] - 2026-09-27

### Added

- PDF output from images (`src/io/pdf`): a page of each image at its own size; JPEGs embedded unchanged, every other image deflated with PNG predictors and its alpha as a soft mask, streaming. `sublime convert a.png b.jpg c.tif scan.pdf` merges images into one PDF, a page each. Map in `DOCS/formats/pdf.md`.
- PDF to images: a PDF object model (cross-reference tables and streams, object streams, repair of broken cross references) and a page's largest image read to any image format, `--page N` to choose the page; PDF to JPEG copies an embedded JPEG unchanged.
- LZW decoding is shared between TIFF and PDF (`src/io/lzw.rs`).
- Benchmark pairs `png-pdf` (against printpdf and lopdf with the png crate) and `jpeg-pdf` (against lopdf): every line passes.

### Changed

- The binary size budget is raised 2.40 -> 2.55 MB and the WebAssembly budget 1.20 -> 1.30 MB for PDF (the object model, filters, and image reader: about 80 KB).
- The PNG writer's filtered, deflated row stream is shared (`FilteredZlib`), so a PDF image stream is the same bytes a PNG's IDAT chunks hold; PNG output is unchanged byte for byte.
- The PDF reader streams an image under a lone Flate filter a row at a time (inflate, predictor, color, soft mask) instead of holding the stream, its samples, and its pixels: 46 MB against 177 on a 41 MB file, flat pages twice as fast.
- PDF to JPEG writes the embedded JPEG from the file's bytes without copying it first.

## [0.22.0] - 2026-09-27

The image set: QOI, Netpbm, TGA, ICO and CUR, and TIFF, each reaching
every other image format, with an area-averaging downscale for icons;
a faster PNG reader that also reads the highly compressed chunks it
refused since 0.19.0; and deflate that stops searching on noise.

### Fixed

- A PNG whose small image data inflates far past the reader's step (a 1.2 KB chunk holding a 256 KB image, as Pillow writes flat icons) is read whole; the reader stopped when the chunk's bytes were used up, with output still inside the inflater, and called it cut short. In every release since 0.19.0.

### Added

- TIFF both ways (`src/io/tiff.rs`): the first page read from strips or tiles, chunky or planar, uncompressed, LZW, deflate, or PackBits, with the horizontal predictor, at 1 to 16 bits in gray, palette, RGB, or CMYK with either kind of alpha; written as 8-bit deflate strips with the predictor. Pair `tiff-png` against the image and tiff crates. Map in `DOCS/formats/tiff.md`.
- ICO both ways and CUR read (`src/io/ico.rs`): the largest, deepest entry read from PNG or BMP entries (AND masks, alpha-less 32-bit entries as Windows reads them); icons written with the standard sizes that fit, the source itself as the largest when it fits in 256, from one streaming downscale. Pair `ico-png` against the image crate. Map in `DOCS/formats/ico.md`.
- An area-averaging downscale (`src/image/resize.rs`) that streams source rows and weights color by alpha.
- TGA both ways (`src/io/tga.rs`): every common layout read (color-mapped, truecolor, gray; raw and RLE; 15 to 32 bits; both orientations), top-down RLE written as Pillow writes it; a bottom-up file holds its bytes, not its pixels. Pair `tga-png` against the image and png crates. Map in `DOCS/formats/tga.md`.
- Netpbm (`src/io/netpbm.rs`): PBM, PGM, PPM in plain and raw forms and PAM, one streaming reader for every form and a writer for each kind, to and from every image format. Pair `ppm-png` against the image and png crates. Map in `DOCS/formats/netpbm.md`.
- QOI both ways (`src/io/qoi.rs`): a streaming reader and a writer that produces `qoi.h`'s bytes, to and from every image format. Pair `qoi-png` against the qoi and png crates. Map in `DOCS/formats/qoi.md`.

### Changed

- The binary size budget is raised 2.25 -> 2.40 MB and the WebAssembly budget 1.10 -> 1.20 MB for the 0.22 image formats (QOI, Netpbm, TGA, ICO, the downscale, and TIFF to come).
- Deflate on noise searches one position in eight and writes the rest as literals (literals are what pays there): a noisy photograph's PNG writes in 40% of the time and a little smaller; the lossless WebP photo decode goes from 53 to 93 MB/s.
- The benchmark harness removes an `out-*` output before each timed run, so both sides write a fresh file (a rename over an existing file costs a writeback on btrfs and ext4 that a truncate does not).
- The PNG reader relies on each chunk's CRC-32 and no longer sums Adler-32 over the decoded data (the png crate skips it by default too): 7% faster on a large photo, 20% on flat images.
- Image pairs are generated from one table of codecs, each saying what its reader and its writer lose: every reader reaches every writer, and each pair's fidelity carries both texts (a new raster format is one table row).

## [0.21.0] - 2026-09-27

WebP, both ways: the lossless and lossy decoders bit-exact with
libwebp, and a lossless encoder with `--quality` as its effort; a
deflate at zlib level 6's ratio or better, so every PNG, DOCX, and
XLSX written is smaller and faster; the `xlsx -> csv` memory
regression of 0.19.0 fixed.

### Added

- WebP (`src/io/webp`): the RIFF container in its simple and extended forms (alpha, metadata chunks reported, an animation's first frame placed on its canvas); the lossless bitstream (VP8L: prefix codes, meta codes, the color cache, LZ77, and the predictor, cross-color, subtract-green, and color-indexing transforms); lossy key frames (VP8: segmentation, both loop filters, every intra mode, with libwebp's fancy upsampling and color conversion), streaming by macroblock row. All 224 Pillow-written fixtures decode bit for bit to libwebp's pixels (`tests/webp_suite.rs`). Map in `DOCS/formats/webp.md`.
- `--quality` sets lossless WebP effort, as cwebp reads it: 50 and under writes one predictor without a search, 90 and up chooses predictors by an entropy estimate on every row (1 to 1.5% smaller), anything else is the default.
- A lossless WebP writer: a palette with packed indices for images of up to 256 colors; otherwise subtract-green and a predictor chosen per 16x16 tile, runs, a color cache, and one set of prefix codes, in two passes that hold no symbol stream. Pillow reads its files to the same pixels.
- `webp -> png`, `webp -> bmp`, `webp -> jpeg`, `png -> webp`, `bmp -> webp`, `jpeg -> webp`. Every image pair now streams through one path: the reader hands rows to whichever writer.
- Magic bytes may hold a wildcard byte, so a RIFF form (`RIFF????WEBP`) is told apart from other RIFF files.
- Benchmark pair `webp-png` against the `image` crate (image-webp) with libwebp's size as context.
- The binary size budget is raised 2.1 -> 2.25 MB and the WebAssembly budget 1.05 -> 1.1 MB for WebP (two decoders, an encoder, and the VP8 tables: 125 KB).

### Changed

- Deflate's default level (PNG, and the parts of DOCX and XLSX that use it) is zlib's lazy evaluation with chains hashed on four bytes and a price check on short matches, priced by the last block's codes: zlib level 6's ratio or better at about its speed. PNGs are 1 to 13% smaller on photographs, three times smaller on flat images, and prose deflates 20% smaller, and faster to write on every recorded pair (jpeg -> png photo 87 -> 100 MB/s, bmp -> png 31.5 MB against the png crate's 32.2). The bit writer emits 32-bit words (DOCX writes about 50% faster, csv -> xlsx twice as fast).
- The lossless WebP encoder is faster, with the same output byte for byte except where noted: predictors computed as byte loops over whole rows, the first pass's choices (cache hits, copies) recorded in two bits per pixel so the writing pass replays them, each literal written in one call, and the palette built as rows arrive, a byte per pixel, so an image of up to 256 colors never holds ARGB words (flat encode 428 -> 659 MB/s at 52 MB where it held 96). Predictor tiles are scored on every other row with four candidates (top, average, select, gradient), within 0.3% of the six-candidate output. Photo encode 183 -> 248 MB/s.
- The VP8 loop filter works on an eight-sample window, loaded whole across a vertical edge (about 3% of a lossy decode).
- The Huffman code builder behind deflate (and now WebP) sorts once and merges from two queues, O(n log n) where it re-sorted per merge; large alphabets build in microseconds.

### Fixed

- `xlsx -> csv` holds 425 MB on the benchmark workbook again, where 0.19.0 raised it to 950: the whole-part inflate sizes its buffer from the entry's size and hands it over instead of copying, and a growing inflate buffer no longer zero-writes its unused half (a 326 MB sheet held a 512 MB buffer and a copy of it).
- `sublime convert in.png - --to webp` writes to stdout: `-` as the output means stdout, as it means stdin as the input (it wrote a file named `-`).

## [0.20.1] - 2026-09-26

JPEG encode margins: chroma from summed RGB.

### Changed

- The JPEG encoder computes 4:2:0 chroma once per 2x2 block from the block's summed RGB (the conversion is linear, so this is the average of the four pixels' chroma, rounded once instead of twice): a quarter of the chroma arithmetic and no downsampling pass. The photo encode runs 151 ms against jpeg-encoder's 163 where it was level, at the same or higher PSNR. The Huffman coder walks nonzero AC coefficients by a 64-bit mask, as libjpeg-turbo does.

## [0.20.0] - 2026-09-26

JPEG, both ways, streaming: a decoder bit-exact with libjpeg-turbo
and an encoder with `--quality`; with it, a faster deflate on
photographic data and a leaner PNG filter selection.

### Added

- JPEG (`src/io/jpeg`): a reader for baseline, extended sequential, and progressive files of one or three components (every subsampling, restart intervals, optimized tables, the Adobe transform flag), matching libjpeg-turbo's pixels bit for bit (the accurate integer IDCT, fancy upsampling, fixed-point color); an interleaved baseline scan streams one MCU row at a time into a `RowSink`, progressive and per-component scans collect coefficients first. A writer of JFIF baseline at a quality (the IJG table scaling, 4:2:0 below 90 and 4:4:4 from 90, standard Huffman tables so it streams sixteen rows at a time, alpha flattened onto white). Map in `DOCS/formats/jpeg.md`; oracles in `tests/jpeg_suite.rs` (140 Pillow-written fixtures decoded bit-exact, 6 corrupt files refused, round trips through our writer).
- `jpeg -> png` and `jpeg -> bmp` (conditional: Exif orientation reported and not applied, metadata dropped), `png -> jpeg` and `bmp -> jpeg` (lossy), all streaming: 5 to 6 MB peak on a 46 MB image where the crates hold 51 to 70.
- `--quality <1-100>` on `convert` (and batches): the quality a lossy image writer encodes at, 85 when absent.
- The binary size budget is raised 2.0 -> 2.1 MB and the WebAssembly budget 1.0 -> 1.05 MB for JPEG (the decoder with its progressive path, the encoder, and their tables: 100 KB).
- Benchmark pair `jpeg-png` against the `image` crate (zune-jpeg) and the `jpeg-encoder` crate, with output size and PSNR against the source pixels at quality 85 as extra rows, and `[stock]` rows for a photograph at `bench/data/stock.jpg`.

### Changed

- Deflate's chain budget shrinks while recent matches average under eight bytes (was five): the words benchmark keeps its 14.2% ratio and decoded photographs, whose matches run five to seven bytes everywhere, encode to PNG twice as fast at the reference's own size (a decoded 46 MB photo: 1.14 -> 0.50 s).
- The PNG writer's filter selection runs its trial on every fourth row and keeps the winner for the rows between (sizes moved by at most 1.4% on the benchmark inputs, a flat image writes 25% faster), tries Sub first and None last, stops a trial as soon as its running sum passes the best (libpng's rule), and stops trying once a filter's residuals average under a sixteenth; both Paeth predictors use stb_image's formulation, which compiles branch-free (a Paeth-heavy 418 MB photograph decodes 8% faster).
- The JPEG encoder quantizes by a vectorized reciprocal multiply instead of a division per coefficient, and writes bits four bytes at a time when none is 0xFF; the decoder short-cuts flat blocks.

## [0.19.0] - 2026-09-26

The image category opens: an 8-bit pixel hub, PNG in and out, BMP in
and out, both directions streaming rows so no image is held, on a
resumable inflater and a faster CRC-32 and deflate. Every line of the
`png-bmp` pair passes against the `png` and `image` crates, on the
generated shapes and on a stock photograph.

### Added

- The image hub (`src/image`): an 8-bit pixel buffer in gray, gray+alpha, RGB, or RGBA that every raster format reads into and writes from, and `RowSink`, the row-at-a-time contract a reader hands rows to and a writer takes them from.
- PNG (`src/io/png`): a reader for every bit depth, color type, palette, transparency key, and interlace the specification allows, fed in pieces as the file arrives; a writer of 8-bit images with per-row adaptive filters and deflated IDAT chunks; `read_png_rows` and `PngRows` as the streaming forms of both. Map in `DOCS/formats/png.md`; oracles in `tests/png_suite.rs` (116 PngSuite images against Pillow's pixels, 14 corrupt images refused) and `tests/png_bmp.rs`.
- BMP (`src/io/bmp`): a reader for 1-, 4-, 8-, 16-, 24-, and 32-bit files with palettes, channel masks, top-down rows, and V4 and V5 headers (RLE is refused), a writer of 24-bit BGR or 32-bit BGRA with an alpha mask, and `read_bmp_rows` and `BmpRows` as their streaming forms. Map in `DOCS/formats/bmp.md`.
- `png -> bmp` (conditional: 16-bit samples become 8-bit, gray becomes RGB, metadata dropped) streams rows from the unfilter into a top-down BMP (a negative height, which every common reader takes), holding no image: 5 MB peak on a 61 MB image, 438 MB/s of decoded pixels against the crates' 412 on the photo shape and 1011 against 714 on the flat one. An interlaced PNG is decoded whole first and handed over row by row.
- `bmp -> png` (lossless) streams rows from the BMP reader into the PNG writer, which needs only the row above. A top-down BMP is never held (4 MB peak on a 418 MB image, where the crates hold 887); a bottom-up one, stored last row first, is held once as file bytes and handed over from the end (65 MB on a 61 MB image against the crates' 160). 150 MB/s of input plus pixels against 145 on the photo, 996 against 619 on the flat image, writing a smaller file than the crates on the flat image and a 4% larger one on the incompressible photo.
- Benchmark pair `png-bmp` against the `png` and `image` crates on 4000 by 4000 RGBA images in two shapes (a gradient with independent per-channel noise, and flat blocks), the png crate's fast level as context, and `[stock]` rows on a photograph placed at `bench/data/stock.png` (never committed): on an 11220 by 9775 RGBA photo, decode 458 against 413 MB/s at 5.5 MB against 424, encode 233 against 176 MB/s writing 29 MB against 44. The benchmark standard's README defines the `[stock]` marker.
- The binary size budget is raised 1.9 -> 2.0 MB and the WebAssembly budget 0.9 -> 1.0 MB for the image category (the PNG and BMP codecs, the streaming inflater, and the sixteen CRC tables).

### Changed

- The inflater (`src/io/deflate/inflate.rs`) is resumable: it takes input in pieces of any size, hands output back in slabs, and keeps a 32 KiB window, so the PNG reader (and later the ZIP readers) never hold a compressed stream whole. Its literal path reads a 12-bit table that packs up to three short literal codes per entry and decodes up to three entries, nine literals, from one refill, the second and third lookups taking their bits from the unchanged buffer (fdeflate's loop shape, in safe code like theirs); output goes through an index into a reused slab. The one-shot `inflate` is the same code and decodes the benchmark's 61 MB of pixels in 49 ms where it took 310.
- CRC-32 (`src/io/zip/crc32.rs`) folds sixteen bytes per step over sixteen tables as four interleaved streams joined by one zero-carry operator built per call (zlib's combine), about six times faster than the byte loop; every ZIP-based reader and writer gets it. The tables are statics, since a runtime index on a `const` copies it onto the stack in unoptimized builds and overflowed the Windows main thread.
- Deflate (`src/io/deflate/compress.rs`): the hash chain is a ring of 16-bit back-distances (in cache where the old position array was not), length and distance codes come from tables instead of a scan, the interior of a maximal match is not re-indexed, and the chain budget drops to a twelfth while recent matches have been short (noise, where a long walk finds nothing) and comes back as they lengthen. The 8 MiB words benchmark keeps its 14.2% ratio and runs 116 -> 93 ms; a noisy 61 MB image encodes in 0.73 s where it took 2.35.
- Adler-32 sums even and odd byte lanes over 64-byte blocks and weights them with two 64-bit multiplies per block; the Sub unfilter runs two pixels per word.

## [0.18.0] - 2026-09-26

Batch conversion: directories, globs, parallel workers, atomic writes,
and dry runs on the command line; the formats map as one graph per
category.

### Added

- Batch conversion: `sublime convert` takes several inputs, directories (`-r` to descend), and glob patterns (`*`, `?`, `**`, expanded by the tool where the shell does not), and writes each output named after its input with the target's extension, into `--out-dir` (or a trailing `dir/`) mirroring the input's structure, or beside the input. Files convert in parallel (`--jobs`, one per CPU by default); one file's failure does not stop the rest; files under a directory whose format is unknown are skipped and counted; `--dry-run` lists the plan without writing. Every output, batch or single, is written to a `.part` file and renamed into place, so a failed conversion leaves nothing behind and never disturbs an existing output. New events `file_started`, `file_failed`, and `batch_finished` in both log formats. Exit code is the worst outcome across the batch.
- `sublime convert a.csv b.csv --to tsv` is refused with a pointer to `--out-dir`: the old reading, "write a.csv's TSV over b.csv", would have destroyed an input.
- The binary size budget is raised 1.85 -> 1.9 MB for batch conversion (17 KB: threads, the directory walk, the glob matcher, and the part-file writer; a first draft on `std::sync::mpsc` cost 10 KB more and was replaced by a mutex and a condition variable).

### Changed

- The formats map is one Mermaid graph per category plus one for the crossings between categories, instead of a single graph of everything: a format with a converter into another category is a stadium in its own graph, and the other category is a hexagon in the crossing graph. The binary size budget is raised 1.8 -> 1.85 MB: the binary had 3 KB of headroom after 0.17.0 and this rendering takes 4 KB.

## [0.17.0] - 2026-09-25

The bridge between rows and documents: spreadsheets reach every
document format as tables, and document tables come out as rows; the
paths list doubles.

### Added

- The bridge between rows and documents (`src/io/csv/table.rs`, `src/converters/rows_document.rs`): `csv -> markdown` and `tsv -> markdown` turn rows into a Markdown table (first row the header, rows padded or cut to its width, line breaks in cells folded to spaces, everything GFM would misread escaped), so a spreadsheet reaches HTML, Word, text, Markdown JSON, and every document path through the planner; `markdown -> csv` and `markdown -> tsv` take a document's first table out as rows, so Word, Pages, and HTML tables reach every row and hub format. The paths list doubled (88 -> 184). Oracles in `tests/rows_document.rs`.
- Benchmark pair `csv-markdown` against Miller (`mlr --icsv --omd`, a real tool) with the csv crate and a bespoke table printer as context, and pulldown-cmark with the csv crate for the reverse, every line passing.

### Changed

- The formats map's Mermaid diagram draws an edge between categories to the other category's box (`csv -- conditional --> document`), since the hub behind the box carries it on to every format there; edges inside a category are unchanged.
- Markdown, for every path through it: the writer copies plain text in runs and scans for list-opening digits only where they can matter; the block parser keeps a table's cells in one vector with row ends instead of one vector per row (markdown -> csv on a million-row table 295 -> 215 MB); inline rendering hands plain text (no inline syntax, no autolink start) through as one event without the node machinery (markdown -> csv 108 -> 121 MB/s).

## [0.16.0] - 2026-09-25

Excel workbooks: a chosen sheet to CSV, TSV, JSON, and JSON Lines, and
CSV or TSV to a workbook, the first format built on the ZIP, XML, and
row work together.

### Added

- Excel workbooks: `src/io/xlsx/reader.rs` reads one sheet of a workbook into rows (the sheet list and relationships, shared strings with rich text, date detection from the cell styles, serial dates to ISO 8601, booleans, errors, formulas' cached values, gaps and the sheet dimension, the 1904 epoch) and `src/io/xlsx/writer.rs` writes rows into a one-sheet workbook streamed into the ZIP. Paths `xlsx -> csv`, `xlsx -> tsv`, `csv -> xlsx`, `tsv -> xlsx`, all conditional; JSON and JSON Lines reach through the row converters. `--sheet <name|number>` on `convert` picks the sheet read or names the sheet written. Oracles in `tests/xlsx_rows.rs` over hand-built fixtures in `tests/fixtures/xlsx`. Map in `DOCS/formats/xlsx.md`.
- Benchmark pair `xlsx-csv` against `calamine` with the `csv` crate (read) and the `csv` crate with `rust_xlsxwriter` (write), every line passing. Wasm size budget raised 850,000 -> 900,000 for the reader and writer.

## [0.15.0] - 2026-09-25

TSV and JSON Lines, and every row path among CSV, TSV, JSON, and JSON
Lines, all streamed in constant memory; the data category's planned set
is complete.

### Added

- TSV: the CSV reader and writer take a separator (`CsvReader::with_delimiter`, `CsvWriter::with_delimiter`, a tab scanner in `io::scan`), and the row converters are parametrized by it: `tsv -> json`, `json -> tsv`, `csv <-> tsv` (lossless, quoting for the target's separator), and TSV to and from JSON Lines. Extensions `.tsv` and `.tab`.
- JSON Lines: `jsonl -> json` (lossless) and `json -> jsonl` (an array becomes one line per element, any other root one line) through a token copier (`io::json::copy`) that never builds a tree; `csv -> jsonl`, `tsv -> jsonl`, `jsonl -> csv`, and `jsonl -> tsv` as the row converters' line mode. Extensions `.jsonl` and `.ndjson`. Errors carry the line.
- Oracles in `tests/rows.rs`; benchmark pairs `tsv-json` (against the `csv` crate with a tab delimiter) and `jsonl-json` (against `serde_json`'s stream deserializer), every line passing. Size budget raised 1.75 -> 1.8 MB for the two formats and twelve paths.

### Changed

- `CsvToJson` and `JsonToCsv` are values (`CSV_TO_JSON`, `TSV_TO_JSON`, `CSV_TO_JSONL`, `TSV_TO_JSONL`, and the reverse four) carrying their separator and row shape, not unit structs.

## [0.14.0] - 2026-09-25

Direct conversions between TOML, YAML, and XML, so the config trio and
XML reach each other in one step with nothing lost to a JSON hop.

### Added

- Direct pairs between the hub formats: `toml <-> yaml`, `toml <-> xml`, and `yaml <-> xml` (`src/converters/hub.rs`, one reader and one writer with no JSON in between). The planner now takes them instead of the two hops through JSON; the output is the same document, and infinities and NaN stay floats where JSON turned them into strings. Oracle in `tests/hub_pairs.rs`: every fixture through the direct pair and through JSON reads back to the same JSON. The pairs are the measured readers and writers back to back, so they carry no benchmark document of their own.

## [0.13.1] - 2026-09-25

The value hub as an arena tree: every TOML, YAML, and XML path uses a
third of the memory and reads up to twice as fast.

### Changed

- The value hub is an arena (`value::Tree`): 32-byte nodes chained by index, strings as spans into one text buffer, aliases copied by node with the text shared. TOML, YAML, and XML read into it and write from it, and JSON reads into it through the sink. Peak memory on the dense shapes fell 2.7 to 3.4 times (toml -> json 654 -> 237 MB, yaml -> json 615 -> 235 MB, xml -> json 570 -> 171 MB) and throughput rose 1.2 to 1.9 times (toml -> json 79 -> 148 MB/s, yaml -> json 82 -> 129 MB/s, xml -> json 104 -> 145 MB/s); every pair's rows are recorded in its benchmark document. `value::MemberIndex` now serves every table of a tree; the TOML and YAML readers use it instead of their own.

## [0.13.0] - 2026-09-24

XML both ways under the xmltodict mapping, with a strict streaming
reader; the data category now joins CSV, JSON, TOML, YAML, and XML, every
pair benchmarked ahead of its reference crate.

### Added

- XML as a data format: `src/io/xml/tree.rs` reads a document into the value hub under the mapping xmltodict and quick-xml share (elements as objects, attributes as `@name`, text as `#text`, repeated elements as arrays, every value a string), with a strict tokenizer that refuses what `xmllint` refuses and says where; `src/io/xml/writer.rs` writes the mapping back, pretty printed. Paths `xml -> json` and `json -> xml`, both conditional; TOML, YAML, and CSV reach XML through JSON. Oracles in `tests/xml_json.rs` over the fixtures in `tests/fixtures/xml`. Map in `DOCS/formats/xml.md`.
- Benchmark pair `xml-json` against `quick-xml` with `serde_json` doing the same mapping, dense and prose shapes. Size budget raised 1.7 -> 1.75 MB for the reader and writer.
- `value::MemberIndex`, the lazy per-table member index (a scan under sixteen members, a map above), shared by hub readers.

### Changed

- The XML reader pulls its input through a 256 KiB sliding window instead of holding the file: xml -> json peak memory on 194 MB of prose 505 -> 310 MB, and text runs, names, and whitespace are scanned a word at a time over the window (dense 90 -> 103 MB/s).

## [0.12.0] - 2026-09-24

YAML both ways: a YAML 1.2 core-schema reader and a block-style writer on
the value hub, so YAML, TOML, JSON, and CSV all reach each other;
benchmarked ahead of serde_yaml on every line, and both hub writers now
stream.

### Added

- YAML: `src/io/yaml/reader.rs` reads YAML 1.2 with the core schema (block and flow collections, the five scalar styles with folding and chomping, anchors and aliases, merge keys, tags, directives, multi-document streams, errors located by line and column) and `src/io/yaml/writer.rs` writes block-style YAML (strings plain when they read back unchanged, quoted otherwise, multi-line strings as literal blocks). Paths `yaml -> json` (conditional) and `json -> yaml` (lossless); TOML and CSV reach YAML through JSON. Oracles in `tests/yaml_json.rs` over the fixtures in `tests/fixtures/yaml`, plus every JSON fixture in the repository through YAML and back. Map in `DOCS/formats/yaml.md`.
- Benchmark pair `yaml-json` against `serde_yaml` with `serde_json`, dense and prose shapes. Size budgets raised for the reader and writer: binary 1.65 -> 1.7 MB, wasm 800,000 -> 850,000.

### Changed

- The tree-to-JSON walk with its loss reporting moved from the TOML converter into `io::json::from_value`, shared by every hub format; the TOML and YAML writers share one double-quoted string escaper in the hub.
- The TOML and YAML writers hand the sink 64 KiB chunks as they go (`value::ChunkedText`) instead of holding the whole document as one string: json -> yaml peak memory on 180 MB of prose 489 -> 299 MB.

## [0.11.0] - 2026-09-24

TOML, the first tree-shaped data format, both ways through a new value
hub that YAML and XML will share; benchmarked ahead of the `toml` crate
on every line.

### Added

- TOML: `src/io/toml/reader.rs` reads TOML 1.0 (every key, table, array-of-tables, inline table, string, number, and datetime form, with the definition rules enforced and errors located by line and column) and `src/io/toml/writer.rs` writes it (plain members before headers, inline arrays and tables, floats that read back as floats). Paths `toml -> json` and `json -> toml`, both conditional; CSV reaches TOML through JSON. Oracles in `tests/toml_json.rs` over the fixtures in `tests/fixtures/toml`. Map in `DOCS/formats/toml.md`.
- The value hub (`src/value`): the tree the tree-shaped data formats share, with a push-mode `ValueSink` for readers that can stream and a `TreeBuilder` for those that cannot. JSON reads into it (`io::json::parse_into`); the old `JsonValue` is gone.
- Benchmark pair `toml-json` against the `toml` crate with `serde_json`, dense and prose shapes, every line passing. Size budget raised 1.6 -> 1.65 MB for the reader, the writer, and the hub (27 KB).

### Changed

- TOML -> JSON reports a loss once per key path with array indices elided (`record[].created`), not once per row.
- `bench/run.sh` reads the peak-memory number from the last line GNU time writes, so a conversion that exits 2 (completed with loss) is measured instead of failing the row.

## [0.10.0] - 2026-09-24

HTML and plain text input, closing the document category's one-way
streets: every document format Sublime knows now reads and writes
through the hubs (Word, Markdown, HTML, text, Markdown JSON, with Pages
feeding them all).

### Added

- HTML input: `src/io/html/reader.rs` reads HTML into the Markdown event stream with a tokenizer and an element stack (no DOM): paragraphs, headings, quotes, code blocks with languages, lists (loose when the first item holds a paragraph), tables with alignment, links, images, emphasis, code spans, hard breaks, rules, cmark-gfm footnotes and task lists, full entity decoding, browser-style whitespace collapsing, and tag soup taken in stride (unclosed `p` and `li`, stray end tags, uppercase names, unquoted attributes); scripts, styles, and the head are skipped. Paths `html -> markdown`, `text`, `markdown-json`, `docx`. Oracles in `tests/html_document.rs`: the writer's HTML for 580 CommonMark and every GFM example reads back to itself, and a page of tag soup reads to the expected Markdown. Map in `DOCS/formats/html.md`.
- Plain text input: `src/io/text/reader.rs` reads paragraphs from runs of lines; `text -> markdown`, `html`, `docx`, `markdown-json`, declared conditional.
- Benchmark pairs `html-markdown` (against `htmd`), `html-text`, `html-docx`, and `text-markdown`. Size budgets raised for the two readers: binary 1.56 -> 1.6 MB, wasm 750,000 -> 800,000.

### Changed

- Word output from the events bridge streams: `DocxStream` writes the body one top-level block at a time as the builder closes it (`DocumentBuilder::streaming`), and the parts that depend on the whole (styles, numbering, footnotes, media) follow at the end. `markdown -> docx`, `html -> docx`, and `text -> docx` no longer hold the whole model; the Word writer's methods take the document as a parameter instead of holding it. Links are written as `HYPERLINK` fields, as Pages writes them, so a document of a hundred thousand links carries no relationship table (80 MB less on the dense benchmark shape); `numbering.xml` streams into the package in parts; and a ZIP entry over 1 MB is compressed in parts, since the compressor's chain table is four bytes per input byte. Dense `html -> docx` fell from 365 to 59 MB peak.

## [0.9.0] - 2026-09-24

Markdown into Word. The events bridge builds the document model from the
Markdown event stream, so Markdown and Markdown JSON reach Word with named
styles; 472 CommonMark and 21 GFM examples survive the bridge, and the
projection out of Word learned code, quotes, and rules by style name.

### Added

- Markdown into Word: `src/document/from_events.rs` builds the document model from the Markdown event stream (headings with outline levels, paragraphs, quotes by indent, code blocks as one paragraph of lines, code spans, lists with nesting and start numbers, tables with alignment, links, emphasis, footnotes, rules, images by data URI), with named styles Word users know; `markdown -> docx` and `markdown-json -> docx`, declared conditional (raw HTML dropped, other images become links, loose lists come out tight). Oracles in `tests/markdown_docx.rs`: 472 CommonMark and 21 GFM examples survive the bridge, and a document with every construct survives the trip through a Word file. Benchmark pair `markdown-docx` against pulldown-cmark feeding docx-rs. Size budget 1.53 -> 1.56 MB for the bridge, the converter, and the projection's formatting stack (binary 1,544,072 bytes).

### Changed

- The Markdown projection reads code blocks, quotes, and rules out of Word documents by their style names (`Source Code`, `Code`, `HTML Preformatted`, `Quote`, `Block Text`, `Horizontal Line`, and the character styles `Source Text`, `Code`, `HTML Code`, `Verbatim Char`); opens and closes inline formatting as a stack ordered by what the next run keeps, so `**foo *bar* baz**` no longer closes and reopens the bold around the italic; opens an empty list item as an item; and links bare email addresses by the GFM rules (`a@b-` is not one).

## [0.8.0] - 2026-09-24

Word input. A `.docx` reads into the document model, so Word reaches
Markdown, HTML, text, and Markdown JSON; proven against Apple's own Word
exports and benchmarked at 128 to 164 MB/s of uncompressed input on the
three pairs, every line passing.

### Added

- Word input: `src/io/docx/reader.rs` reads a `.docx` into the document model (styles with `basedOn` chains and document defaults, numbering with style links and start overrides, sections with headers and footers, footnotes and endnotes, tables with merged cells, inline and anchored pictures, text boxes, hyperlinks as elements and as fields, page fields, tracked changes, Office Math as text), giving `docx -> markdown`, `html`, `text`, and `markdown-json`. Proven against Apple's Word exports of the Pages fixtures (same text as the Pages documents on 22 of 28) and by reading our own Word output back to the same Markdown (`tests/docx_document.rs`). Map in `DOCS/formats/docx.md`. Size budget 1.43 -> 1.53 MB for the reader (binary 1,515,672 bytes); wasm budget 700,000 -> 750,000 (module 728,388).
- Benchmark pairs `docx-markdown`, `docx-html`, `docx-text` (the last against `docx-rs`), and the standard's rule for compressed inputs: throughput over the uncompressed bytes the reader parses.
- `DOCS/FORMATS.md` ends with a generated Mermaid map of the converters (`sublime paths --markdown`); the README gains an Install section and a binary-or-browser table.

### Changed

- The XML reader hands whitespace-only text nodes through (a Word run of one space is text); the MathML text helper skips them itself. The Markdown projection drops line breaks at the very end of a paragraph.

## [0.7.0] - 2026-09-24

Sublime in the browser: the converter ships as a WebAssembly module with every
release, built and smoke-tested from the same commit as the binaries.

### Added

- Sublime in the browser: `wasm/` builds the whole converter as a WebAssembly module (`sublime.wasm`, 681 KB, 282 KB gzipped) with a small ES module (`sublime.js`) that loads it and exposes `convert`, `formats`, `paths`, and `formatFor`, plus a working page (`index.html`). Every format and path the command line has runs on the visitor's machine. CI builds the module, runs its smoke test under node, and checks it against `wasm/size-budget`; every release publishes `sublime-<version>-wasm.zip` beside the binaries from the same commit, and the release workflow refuses a tag whose two crate versions differ.

### Changed

- The planner runs a multi-hop plan through in-memory buffers where there are no threads (`planner::execute_in_memory`, chosen on `wasm32`); the threaded chain moved to `planner::chain` and is compiled out there.

## [0.6.1] - 2026-09-24

A performance release for the Pages paths, measured pair by pair in
`DOCS/benchmarks/`: memory passes on every Pages row, Word passes every
goal under the compressed-output measure, a real resume converts to Word in
3 ms at 4.8 MB, and the text and JSON paths' throughput on the synthetic
dense shape stands at 30 to 40 MB/s against the 50 MB/s target, recorded as
a standing target with the structural levers named.

### Changed

- Table spans in the Pages reader are 16 bytes; the Snappy decoder copies overlapping runs in doubling chunks instead of a byte at a time.
- Benchmark standard: a path whose output is a compressed package (Word) measures throughput over the bytes it handles, input plus uncompressed output, since the compressor's work is proportional to what it must compress; the Word pair passes every goal under it (150 MB/s), and its rate per input byte stays as an extra row.
- The Pages reader reads its attribute tables with forward cursors instead of a binary search per run, copies a storage's text into the arena once, and splits ASCII paragraphs by byte scan; the Markdown projection caches resolved style chains. Dense-shape text paths 32 -> 40 MB/s. Size budget 1.42 -> 1.43 MB.
- On the document paths the attribute tables of a text storage stay encoded in the tree (`Tree::deferred`, `Node::Deferred`) and the reader parses them straight into vectors; dense-shape peak memory fell from 70 to 48 MB and every Pages document row now passes the memory goal. The Word writer interns repeated run formatting into character styles (`w:rStyle`), keeping the toggle properties inline; the dense-shape XML shrank from 19.3 to 15.6 MB. Size budget raised from 1.41 MB to 1.42 MB for the typed decode (binary 1,414,792 bytes).
- The document paths decode only the objects a document reaches (`Package::read_scope` with `Scope::Document`): references are followed from the document root, the package metadata, and the calculation engine, never through the stylesheet, theme, or view-state hubs. A real resume converts to Word in 3 ms at 4.8 MB peak (from 5 ms and 7 MB). The fast deflate level walks one candidate and skips indexing inside long matches; the Word XML no longer repeats sizes as `w:szCs` or marks every text node `xml:space`.
- The Word writer streams its body into the package in 256 KiB parts: `ZipWriter::begin_deflated`, `write_part`, and `end_deflated` write a deflated entry in sync-flushed parts with a data descriptor, and `deflate_part` with `Level::Fast` compresses each part. Word memory on the benchmark inputs fell from 175 to 75 MB (dense) and 94 to 45 MB (prose).
- The document model is a text arena with interned properties, links, revisions, images, and strings: a run is 64 bytes and owns no heap, `Document::paragraph_text` replaces `Paragraph::text`, and readers intern through the document. On the 55,000-paragraph benchmark input the text paths dropped from 142 to 75 MB peak and gained a third in throughput; Word from 232 to 175 MB. Size budget raised from 1.4 MB to 1.41 MB for it (binary 1,400,448 bytes after trimming).

### Added

- Every Pages pair is judged against the same two goals, 50 MB/s of input and 64 MB peak, defined in `pages-json.md`, since no peer reads the format; the two directions of a pair are never judged against each other. The Pages documents are rewritten to the template with those goals.
- Benchmark standard (`DOCS/benchmarks/README.md`): the same throughput and peak memory rows, units, and reference wording in every pair document, a Latest line at the top of each, and binary size and startup moved to `binary.md` per release.
- Benchmark pairs for Pages (`pages-json`, `pages-docx`, `pages-markdown`, `pages-html`, `pages-text`): a generator that scales a fixture into a large package through the lossless JSON form, a decompression floor for the package layer, one script and one document per pair, and a first results block each. The document paths fail their lines; the causes and the 0.6.1 plan are in `STATE.md`.

### Changed

- The Pages reader is no longer quadratic in the paragraph count: the attribute tables are binary-searched and UTF-16 offsets come from a cursor. A 55,000-paragraph document went from 16.9 s to 0.26 s. The Word writer no longer copies its body before compressing it.
- `bench/run.sh` compares the gnu binary against `size-budget` (what CI checks) and records the musl release asset's size beside it.

- Fonts a document asked for but the Mac lacked are written by their requested name (`compatibility_font_name`), as Pages exports them; PostScript font names are split into families generally (`ComicSansMS` -> `Comic Sans MS`, `AvenirNext-DemiBold` -> `Avenir Next`) instead of by a short list. The `fonts` fixture joins the Word comparison suite.

## [0.6.0] - 2026-09-24

### Added

- The document model (`src/document`): the hub between document formats, holding styles, sections with page setup, headers and footers, columns, paragraphs, runs, lists, tables, images, floating objects, footnotes, fields, tracked changes, and equations.
- Pages document reader: body text with paragraph and character styles resolved through the stylesheet, direct formatting from variation styles, lists, links, footnotes, page and section breaks, tables (cell storage, merged regions from the calculation engine, fills, header rows, column widths and row heights), inline and anchored images from the package's data files, floating text boxes and images (groups flattened), headers and footers for first, even, and odd pages, page setup, column layouts, tables of contents with page numbers, page-number and page-count fields, tracked insertions and deletions with their authors, and equations as MathML.
- Word writer and `pages -> docx` (and `pages-json -> docx`): styles by their Pages names, numbering, footnotes, headers and footers with their own parts, media parts with content types, tables with grid spans and vertical merges, inline and anchored pictures, text box shapes, page fields, section breaks (continuous for column changes), tracked changes as `w:ins` and `w:del`. Matches Apple's own export paragraph for paragraph on 23 of 28 fixtures (CI).
- XML reader (`io::xml`) for the tests and future HTML and Word input.
- Benchmark note for the Pages document paths (`DOCS/benchmarks/pages-docx.md`): every path a few milliseconds on a real resume, under 9 MB peak.
- The Markdown writer emits autolinks (`<https://…>`, `<user@host>`) for links whose text is their own address.
- The document model as a Markdown event stream (`document::markdown`), and with it `pages -> markdown`, `pages -> html`, `pages -> text`, and `pages -> markdown-json`: headings by outline level, bullet and numbered lists by level, bold, italic, and strikethrough, links, images by their package file name, tables as Markdown tables (merged cells as empty cells), footnotes as definitions, tracked changes accepted, equations as their text, text boxes after the body in page order. Headers, footers, and page layout are dropped, as Markdown has none.

### Changed

- Size budget raised from 1.2 MB to 1.4 MB for the document pipeline (release binary 1.36 MB).

## [0.5.1] - 2026-09-24

### Changed

- Deflate's Huffman builder sorts by key, which the current clippy requires; no behavior change.

## [0.5.0] - 2026-09-23

### Added

- Snappy compressor (greedy hash matcher). Rebuilt Pages packages are now Snappy-compressed in 64 KiB chunks and come out slightly smaller than Pages' own files (2,154,070 vs 2,164,388 bytes of streams across the fixtures; a real document rebuilt 702 bytes smaller than its original).
- Deflate compressor (32 KiB window, hash chains, dynamic Huffman blocks with a stored fallback) and `ZipWriter::add_deflated`. Ratio and speed are in zlib level 6's class.
- Type 10016 named `TP.UserDefinedGuideMapArchive`, settled from its payload shape against the Pages proto.

### Changed

- Base64 decodes through a lookup table and encodes four bytes at a time; schema field slots are found by a scan for small messages.

## [0.4.1] - 2026-09-23

### Changed

- Pages object trees are one arena per stream (sibling-linked 32-byte entries, strings and bytes as ranges into one buffer) instead of a heap node per field, and `pages-json` is read as a token stream straight into the arena. On the largest fixture, Pages -> JSON went from 16 ms to about 11 ms and JSON -> Pages from 41 ms to 18 ms, with allocation gone from the profile.

## [0.4.0] - 2026-09-23

### Added

- Apple Pages: `pages` <-> `pages-json` converters (native, lossless at the object level). The package is decoded into schema-named object trees that re-encode byte for byte; every fixture round-trips in CI. Formats `pages` (pages) and `pages-json` (no extension).
- Keystones, all zero-dependency: protobuf wire reader and schema-driven tree decoder and encoder, Snappy block decoder and literal encoder, inflate, CRC-32, ZIP reader and stored-entry writer, IWA stream reader, base64, a JSON value tree.
- Pages message schemas (658 messages) and type registry compiled in as packed tables, generated by `scripts/gen-pages-schema.py` from the community's reverse-engineered definitions.
- `sublime inspect`, in `--features dev-tools` builds only: dumps an iWork package's object graph with named fields.
- Pages fixture set: twenty-seven documents with Apple's Word, PDF, and text exports, generated on a Mac by `scripts/pages-fixtures/`.
- `DOCS/formats/pages.md`: the living map of the format.

### Changed

- Size budget raised to 1,200,000 bytes (release binary 1,130 KB: 184 KB of schema tables, about 90 KB of keystone and converter code).
- License: AGPL-3.0-or-later from this point on (releases 0.1.0 to 0.3.0 stay Apache-2.0). Contributions are accepted under Apache-2.0. See `LICENSING.md`.

## [0.3.0] - 2026-09-23

### Added

- Markdown writer (`io::markdown::writer`): events back to Markdown in one canonical form; every specification example round-trips to the same events in CI. Markdown is now a middle node for any format that reaches the event stream.
- Markdown -> plain text converter (native, lossy) and format `text` (txt): readable text with list markers, aligned tables, `text (url)` links, and numbered footnotes.
- Markdown <-> `markdown-json` converters (native, lossless): the event stream as JSON, one object per event, streamed both ways. The format has no extension; select it with `--to`/`--from`.
- Benchmark pairs `markdown-text` and `markdown-json` with their methods documents.
- `DOCS/ROADMAP.md`: tentative formats by category with status and priority tier, keystone building blocks, and a tier list.

### Changed

- JSON tokenizer copies runs of plain string bytes a word at a time (also speeds up JSON -> CSV).
- Converters share `converters::input::read_text_document` for whole-document UTF-8 input.
- Size budget raised to 900,000 bytes (release binary 842 KB after the three Markdown renderers).

## [0.2.0] - 2026-09-23

### Added

- Markdown parser (`io::markdown`): full CommonMark 0.31.2, GFM tables, strikethrough, task lists, autolink literals, tag filter, and footnotes, emitting an event stream. All specification examples run as CI tests.
- HTML writer (`io::html`) rendering Markdown events byte for byte like cmark, with a streaming mode.
- Markdown -> HTML converter (native, lossless). Formats `markdown` (md, markdown) and `html` (html, htm).
- Benchmark pair `markdown-html` against `pulldown-cmark`.
- `DOCS/formats/markdown.md`: parser design, corpus policy, known deviations.
- Formats carry a category (data, document, image, audio, video, archive) shown by `sublime formats` and used to group the formats reference. Code layout stays flat per format.
- Push-mode parsing: `markdown::parse_into` hands events to an `EventSink` as they are made; `HtmlWriter` is one, so the converter never buffers events. Text borrows the source wherever possible.

### Changed

- Size budget raised to 809,000 bytes for the Markdown subsystem (entity table, parser, writer).
- `Input` forwards `read_to_end` and `read_to_string`, so a file input is read into a buffer sized from its length.
- Word-at-a-time scanners (`io::scan`) share one loop; the tail of a slice is loaded without a stack round trip, which was stalling every short text run.

- Benchmarks: one document per pair in `DOCS/benchmarks/` with a methods-section template; harness split into `bench/src/pairs/` modules and `bench/pairs/` scripts, run as `bench/run.sh <pair>`.

## [0.1.0] - 2026-09-22

### Added

- Repository scaffold: crate, release profile, docs skeleton, size budget.
- Format declarations with detection by id, extension, and magic bytes.
- Converter trait, streaming input abstraction with rewind, fidelity and tier types, typed event system with sinks and conversion report.
- Streaming CSV reader with BOM, CRLF, quoting, and blank-line handling.
- CSV writer with minimal quoting.
- Streaming JSON tokenizer with full escape handling and verbatim numbers.
- Compact JSON writer.
- CSV -> JSON converter (native, lossless).
- JSON -> CSV converter (native, conditional): two-pass, constant memory from files.
- Converter registry with uniqueness tests.
- Planner: Dijkstra over the format graph with fidelity costs, --strict pruning, and --via waypoints.
- Multi-hop execution through in-memory pipes with per-hop timing events.
- Hand-written CLI argument parser with help text.
- Human and JSON-lines event renderers.
- CLI: convert, check, formats, paths, version; stable exit codes; JSON output mode.
- Fixture corpus and subprocess CLI tests covering every command and exit code.
- Generated formats reference, contributing guide with the drop-in recipe, docs drift check script.
- CI: fmt, clippy, doc, tests on Linux/macOS/Windows, formats doc drift, size budget, dependency ledger.
- Release workflow: tag verification, five static targets, checksums, changelog-based notes.
- Benchmark harness in `bench/` comparing against the `csv` and `serde_json` pipelines, with reader-only modes for both sides; results recorded in `DOCS/BENCHMARKS.md`.
- Word-at-a-time byte scanner (`io::scan`) used by the CSV reader and JSON writer; no SIMD intrinsics, no dependencies.

### Changed

- JSON writer buffers 64 KiB internally and hands the sink whole chunks; `into_inner` now flushes and returns `io::Result<W>`, and callers must `flush()` before reading the sink.
- CSV reader copies unquoted and quoted runs in bulk instead of one byte per call.
- CSV -> JSON pre-escapes header keys once per conversion (`JsonWriter::prepare_key`).
- Benchmark startup measurement uses the median of isolated runs and prints the process-spawn baseline.
