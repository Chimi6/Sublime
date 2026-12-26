// Subtitles through the module under node: tracks written by
// `createMuxer` into every container and layout, read back as cues by
// `openDemuxer`, and subtitle files. Run from the repository root:
//   node wasm/subtitles.mjs <sublime.wasm>            (the plain loader)
//   node wasm/subtitles.mjs <sublime-threads.wasm> threads
// With ffprobe and ffmpeg installed every file is given to them too. With
// SUBLIME_MEDIA_DUMP=<dir> the files are left there, for players.
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Sublime } from "./sublime.js";
import { SublimeThreads } from "./sublime-threads.js";

const [modulePath, mode] = process.argv.slice(2);
const threaded = mode === "threads";
const module = new Uint8Array(readFileSync(modulePath));
const sublime = threaded ? await SublimeThreads.load(module, { threads: 2 }) : await Sublime.load(module);
const failures = [];
const check = (condition, what) => { if (!condition) failures.push(what); };
const fixture = (name) => new Uint8Array(readFileSync(`tests/fixtures/${name}`));
const dumpDirectory = process.env.SUBLIME_MEDIA_DUMP;
const work = mkdtempSync(join(tmpdir(), "subtitles-"));
const ffmpeg = spawnSync("ffmpeg", ["-version"]).status === 0;
const throws = async (run, words) => {
  try {
    await run();
    return false;
  } catch (error) {
    return error.message.includes(words);
  }
};

/** The packets of a fixture, as an encoder would hand them out. */
async function chunksOf(name) {
  const demuxer = await sublime.openDemuxer(new Blob([fixture(name)]));
  const found = [];
  for (const track of demuxer.tracks) {
    const index = await demuxer.index(track.id);
    const packets = await demuxer.read(track.id, 0, index.count);
    const micros = (ticks) => Math.round(ticks * 1e6 / index.timescale);
    found.push({
      track,
      config: {
        codec: track.codecString, description: track.description ?? undefined,
        codedWidth: track.codedWidth, codedHeight: track.codedHeight,
        sampleRate: track.sampleRate, numberOfChannels: track.channels,
      },
      chunks: packets.map(({ sample, data }) => ({
        data,
        meta: {
          timestamp: micros(index.dts[sample] + index.ptsOffset[sample]),
          dts: micros(index.dts[sample]),
          duration: micros(index.duration[sample]),
          key: Boolean(index.flags[sample] & 1),
        },
      })),
    });
  }
  demuxer.close();
  return found;
}

const CUES = [
  { startUs: 100_000, endUs: 400_000, text: "First <not a tag> & more" },
  // A gap, then two at once.
  { startUs: 1_000_000, endUs: 1_600_000, markup: "<i>slanted</i> and <b>bold</b>" },
  { startUs: 1_200_000, endUs: 1_900_000, text: "Zwölf 字幕\nin two lines" },
];
/** The same as MP4's timed text shows them: a sample at a time. */
const JOINED = [
  [100_000, 400_000, "First <not a tag> & more"],
  [1_000_000, 1_200_000, "slanted and bold"],
  [1_200_000, 1_600_000, "slanted and bold\nZwölf 字幕\nin two lines"],
  [1_600_000, 1_900_000, "Zwölf 字幕\nin two lines"],
];
const plain = (cues) => cues.map(({ startUs, endUs, text, markup }) => [startUs, endUs, text ?? markup.replace(/<[^>]*>/g, "")]);

const sources = { webm: await chunksOf("containers/vp8-opus.webm"), mp4: await chunksOf("demux/h264-aac.mkv") };

/** A file of `format` with the source's chunks and `subtitles`; `late`: the cues are added among the chunks. */
async function mux(format, options, subtitles, { stream = false, late = false, from } = {}) {
  const pieces = [];
  let size = 0;
  const muxer = sublime.createMuxer(format, {
    ...options,
    ...(stream ? { onData: (bytes, position) => { pieces.push([bytes.slice(), position]); size = Math.max(size, position + bytes.length); } } : {}),
    subtitles: late ? subtitles.map(({ cues, ...rest }) => rest) : subtitles,
  });
  const source = (from ?? sources[format === "webm" ? "webm" : "mp4"]).filter(({ track }) => track.kind !== "subtitle");
  const numbers = source.map(({ config }) => muxer.addTrack(config));
  const queue = source.flatMap(({ chunks }, at) => chunks.map((chunk) => ({ at, ...chunk })));
  queue.sort((left, right) => left.meta.dts - right.meta.dts);
  const waiting = late ? subtitles.flatMap(({ cues }, at) => cues.map((cue) => ({ at, cue }))) : [];
  waiting.sort((left, right) => left.cue.startUs - right.cue.startUs);
  for (const { at, data, meta } of queue) {
    while (waiting.length > 0 && waiting[0].cue.startUs <= meta.dts + 100_000) {
      const { at: number, cue } = waiting.shift();
      await muxer.addCues(number, [cue]);
    }
    await muxer.addChunk(numbers[at], data, format === "webm" ? { ...meta, dts: undefined } : meta);
  }
  for (const { at, cue } of waiting) {
    await muxer.addCues(at, [cue]);
  }
  const finished = await muxer.finish();
  if (!stream) {
    return { bytes: finished.bytes, warnings: finished.warnings, layout: finished.layout };
  }
  const bytes = new Uint8Array(size);
  for (const [piece, position] of pieces) {
    bytes.set(piece, position);
  }
  return { bytes, warnings: finished.warnings, layout: finished.layout };
}

const CASES = [
  ["mp4", {}, {}], ["mp4", { faststart: true }, {}], ["mp4", { faststart: true, reserve: 60_000 }, { stream: true }],
  ["mp4", { fragmented: true, fragmentDuration: 0.5 }, { stream: true }], ["mp4", { layout: "end" }, { stream: true, late: true }],
  ["mp4", { fragmented: true, fragmentDuration: 0.5 }, { late: true }],
  ["mov", { faststart: true }, {}], ["webm", {}, {}], ["webm", {}, { stream: true, late: true }], ["mkv", {}, { stream: true }], ["mkv", {}, { late: true }],
];
for (const [format, options, how] of CASES) {
  for (const codec of [undefined, "webvtt"]) {
    if (codec && format === "mov") {
      continue;
    }
    const what = `${format} ${JSON.stringify(options)} ${JSON.stringify(how)} ${codec ?? "text"}`;
    const { bytes, warnings, layout } = await mux(format, options, [
      { language: "en", name: "English", default: true, codec, cues: CUES },
      { language: "pt-BR", forced: true, codec, cues: CUES.slice(0, 1) },
    ], how);
    if (options.reserve) {
      check(layout === "faststart", `${what}: the index is first`);
    }
    const file = `${format}-${Object.keys(options).join("-") || "plain"}${how.late ? "-late" : ""}${how.stream ? "-stream" : ""}-${codec ?? "text"}.${format}`;
    writeFileSync(join(work, file), bytes);
    if (dumpDirectory) {
      mkdirSync(dumpDirectory, { recursive: true });
      writeFileSync(join(dumpDirectory, file), bytes);
    }
    for (const index of ["full", "lazy"]) {
      const demuxer = await sublime.openDemuxer(new Blob([bytes]), { index });
      const texts = demuxer.tracks.filter((track) => track.kind === "subtitle");
      check(texts.length === 2, `${what}: two subtitle tracks, ${texts.length}`);
      const [first, second] = texts;
      check(first.language === "eng" && first.name === "English" && first.default === true && first.forced === false, `${what}: the first track ${JSON.stringify(first)}`);
      check(second.language === "pt-BR" && second.default === false && (second.forced === true), `${what}: the second track ${JSON.stringify(second)}`);
      const cues = await demuxer.cues(first.id);
      const joins = (format === "mp4" || format === "mov") && !codec;
      const wanted = joins ? JOINED : plain(CUES);
      check(JSON.stringify(plain(cues)) === JSON.stringify(wanted), `${what}: ${JSON.stringify(cues)}`);
      check(cues[1].markup === "<i>slanted</i> and <b>bold</b>" && cues[0].markup === "First &lt;not a tag&gt; &amp; more", `${what}: markup ${JSON.stringify(cues)}`);
      check(warnings.some((warning) => warning.includes("was joined")) === joins, `${what}: ${JSON.stringify(warnings)}`);
      demuxer.close();
    }
    if (ffmpeg) {
      const path = join(work, file);
      const probed = spawnSync("ffprobe", ["-v", "warning", "-show_entries", "stream=codec_name,codec_type", "-of", "csv=p=0", path], { encoding: "utf8" });
      const streams = probed.stdout.trim().split("\n").filter((line) => line.includes("subtitle"));
      // ffmpeg reads WebVTT neither in MP4 (data to it) nor in Matroska.
      check(streams.length === (codec && format === "mp4" ? 0 : 2), `${what}: ffprobe ${probed.stdout} ${probed.stderr}`);
      if (!(codec && format !== "webm")) {
        const read = spawnSync("ffmpeg", ["-v", "error", "-copyts", "-i", path, "-map", "0:s:0", "-f", "srt", "-"], { encoding: "utf8" });
        const times = [...read.stdout.matchAll(/(\d\d:\d\d:\d\d,\d{3}) --> (\d\d:\d\d:\d\d,\d{3})/g)].length;
        check(read.stderr === "" && times === (format === "webm" || format === "mkv" ? 3 : 4) && read.stdout.includes("字幕"), `${what}: ffmpeg reads ${read.stdout} ${read.stderr}`);
      }
    }
  }
}

// WebVTT's own: identifiers and settings, kept where the file holds WebVTT.
{
  const cue = { startUs: 0, endUs: 500_000, text: "x", id: "intro", settings: "line:0 align:start" };
  for (const [format, codec, kept] of [["webm", undefined, true], ["mkv", "webvtt", true], ["mp4", "webvtt", true], ["mp4", undefined, false], ["mkv", undefined, false]]) {
    const { bytes, warnings } = await mux(format, {}, [{ codec, cues: [cue] }]);
    const demuxer = await sublime.openDemuxer(new Blob([bytes]));
    const [read] = await demuxer.cues(demuxer.tracks.find((track) => track.kind === "subtitle").id);
    check(kept ? read.id === "intro" && read.settings === cue.settings : read.id === "" && read.settings === "", `${format} ${codec}: ${JSON.stringify(read)}`);
    check(warnings.some((warning) => warning.includes("the place on the picture was dropped")) === !kept, `${format} ${codec} says what it drops: ${JSON.stringify(warnings)}`);
  }
}

// Tracks other programs wrote.
for (const name of ["mkvmerge-srt.mkv", "mkvmerge-webvtt.mkv", "ffmpeg-ass.mkv", "ffmpeg-webvtt.webm", "mp4box-tx3g.mp4", "mp4box-wvtt.mp4", "ffmpeg-text.mov"]) {
  const demuxer = await sublime.openDemuxer(new Blob([fixture(`subtitle/${name}`)]));
  const cues = await demuxer.cues(demuxer.tracks.find((track) => track.kind === "subtitle").id);
  // mkvmerge counts in ticks of the sound's: a time is within one.
  const near = cues.map(({ startUs, endUs, text }) => [Math.round(startUs / 1000) * 1000, Math.round(endUs / 1000) * 1000, text]);
  check(JSON.stringify(near) === JSON.stringify([
    [500_000, 1_250_000, "One slanted & bold"], [1_250_000, 2_000_000, "Two\nlines, größer 字幕"], [3_000_000, 3_900_000, "Red after a gap"],
  ]), `${name}: ${JSON.stringify(cues)}`);
  if (name === "ffmpeg-ass.mkv") {
    // A script's override tags, as markup.
    check(cues[0].markup === "One <i>slanted</i> &amp; <b>bold</b>" && cues[2].markup === "<c.red>Red</c> after a gap", `${name}: ${JSON.stringify(cues)}`);
  }
  check(await throws(() => demuxer.cues(demuxer.tracks.find((track) => track.kind === "audio").id), "not subtitles"), `${name}: sound has no cues`);
}

// Copies: planned or read through, `remux` makes convert's file, the
// samples it rewrites read from the source.
for (const [name, from, to] of [
  ["ffmpeg-text.mov", "mov", "mp4"], ["mp4box-wvtt.mp4", "mp4", "mov"], ["mp4box-tx3g.mp4", "mp4", "mov"],
  ["mp4box-tx3g.mp4", "mp4", "mkv"], ["mkvmerge-webvtt.mkv", "mkv", "mp4"], ["mkvmerge-srt.mkv", "mkv", "webm"], ["ffmpeg-ass.mkv", "mkv", "mp4"], ["ffmpeg-ass.mkv", "mkv", "webm"],
]) {
  const bytes = fixture(`subtitle/${name}`);
  const whole = await sublime.convert(bytes, from, to);
  const copied = await sublime.remux(new Blob([bytes]), from, to);
  const made = copied.blob ? new Uint8Array(await copied.blob.arrayBuffer()) : new Uint8Array(0);
  check(whole.status.startsWith("converted") && Buffer.compare(made, whole.bytes) === 0, `remux ${name} -> ${to}: ${whole.status} ${whole.message}, ${copied.status} ${copied.message}`);
  check(JSON.stringify(copied.losses) === JSON.stringify(whole.losses), `remux ${name} -> ${to} says what convert says: ${JSON.stringify(copied.losses)} ${JSON.stringify(whole.losses)}`);
}

// A track with no cue is still a track; ten thousand cues are no trouble.
{
  const { bytes } = await mux("mp4", { faststart: true }, [{ language: "eng" }]);
  const demuxer = await sublime.openDemuxer(new Blob([bytes]));
  check((await demuxer.cues(demuxer.tracks.find((track) => track.kind === "subtitle").id)).length === 0, "an empty track has no cues");
  const many = Array.from({ length: 10_000 }, (_, at) => ({ startUs: at * 200_000, endUs: at * 200_000 + 100_000, text: `cue ${at}` }));
  for (const format of ["mp4", "mkv", "webm"]) {
    // Given in no order: one call's cues are sorted.
    const { bytes: long, layout } = await mux(format, format === "mp4" ? { faststart: true } : {}, [{ cues: [...many].reverse() }], { stream: true });
    const opened = await sublime.openDemuxer(new Blob([long]));
    const cues = await opened.cues(opened.tracks.find((track) => track.kind === "subtitle").id);
    check(cues.length === many.length && cues[9_999].text === "cue 9999" && cues[9_999].startUs === many[9_999].startUs, `${format}: ${cues.length} cues of ${many.length}`);
    check(format !== "mp4" || layout === "faststart", "room is left for the index of the cues");
  }
}

// Cuts inside, at the edge of and between cues, and with their end inside
// one: `remux` makes convert's file, the edit list plays the text from its
// first tick, and the times are the source's less the cut, for this reader
// and ffmpeg's.
{
  const equal = [0, 1, 2, 3].map((at) => ({ startUs: at * 200_000, endUs: (at + 1) * 200_000, text: `cue ${at}` }));
  const gaps = [{ startUs: 100_000, endUs: 700_000, text: "over" }, { startUs: 800_000, endUs: 950_000, text: "after" }];
  const cutTo = (cues, start, end) => cues
    .filter(({ startUs, endUs }) => endUs > start && startUs < end)
    .map(({ startUs, endUs, text }) => [Math.max(startUs, start) - start, Math.min(endUs, end) - start, text]);
  // The picture's key frames are half a second apart; without it the cut is where it is asked for.
  const from = await chunksOf("mp4/h264-aac.mp4");
  for (const { meta } of from[0].chunks) {
    // Shown from zero on, as the source's edit list has it.
    meta.timestamp -= 166_667;
    meta.dts -= 166_667;
  }
  for (const [name, cues] of [["equal", equal], ["gaps", gaps]]) {
    for (const codec of [undefined, "webvtt"]) {
      for (const options of [{ faststart: true }, { fragmented: true, fragmentDuration: 0.3 }]) {
        const { bytes: source } = await mux("mp4", options, [{ codec, cues }], { from });
        for (const [to, start, end, noVideo] of [["mp4", 0.5, undefined, false], ["mp4", 0.5, 0.85, false], ["mp4", 0.2, undefined, true], ["mp4", 0.75, undefined, true], ["mov", 0.5, undefined, false], ["mkv", 0.5, undefined, false], ["mkv", 0.3, undefined, true]]) {
          const what = `cut ${name} ${codec ?? "text"} ${JSON.stringify(options)} -> ${to} ${start}-${end ?? ""}${noVideo ? " without the picture" : ""}`;
          const how = { start, ...(end ? { end } : {}), ...(noVideo ? { noVideo } : {}) };
          const whole = await sublime.convert(source, "mp4", to, how);
          check(whole.status === "converted-with-loss", `${what}: ${whole.status} ${whole.message}`);
          const copied = await sublime.remux(new Blob([source]), "mp4", to, how);
          check(copied.blob && Buffer.compare(new Uint8Array(await copied.blob.arrayBuffer()), whole.bytes) === 0, `${what}: remux is convert's file`);
          const demuxer = await sublime.openDemuxer(new Blob([whole.bytes]));
          const track = demuxer.tracks.find(({ kind }) => kind === "subtitle");
          const wanted = cutTo(cues, start * 1e6, (end ?? 1e3) * 1e6);
          const found = plain(await demuxer.cues(track.id));
          check(JSON.stringify(found) === JSON.stringify(wanted), `${what}: ${JSON.stringify(found)}, not ${JSON.stringify(wanted)}`);
          check(track.edits.every(({ mediaTicks }) => mediaTicks <= 0), `${what}: ${JSON.stringify(track.edits)}`);
          demuxer.close();
          if (ffmpeg && !(codec && to !== "mov")) {
            const path = join(work, `cut.${to}`);
            writeFileSync(path, whole.bytes);
            const read = spawnSync("ffmpeg", ["-v", "error", "-copyts", "-i", path, "-map", "0:s:0", "-f", "srt", "-"], { encoding: "utf8" });
            const times = [...read.stdout.matchAll(/00:00:(\d\d),(\d{3}) --> 00:00:(\d\d),(\d{3})/g)].map((row) => row.slice(1).map(Number)).map(([a, b, c, d]) => [(a * 1000 + b) * 1000, (c * 1000 + d) * 1000]);
            check(JSON.stringify(times) === JSON.stringify(wanted.map(([from, until]) => [from, until])), `${what}: ffmpeg reads ${JSON.stringify(times)} ${read.stderr}`);
          }
        }
      }
    }
  }
}

// A stretch copied out of a source whose first sample lands past a cue's
// start: the cue is cut there, and the edit list says nothing of it.
{
  const demuxer = await sublime.openDemuxer(new Blob([fixture("mp4/h264-aac.mp4")]));
  const source = demuxer.tracks.find(({ kind }) => kind === "video");
  const index = await demuxer.index(source.id);
  for (const options of [{}, { faststart: true }, { fragmented: true, fragmentDuration: 0.2 }]) {
    const muxer = sublime.createMuxer("mp4", options);
    const track = muxer.addTrack({ codec: source.codecString, description: source.description, codedWidth: source.codedWidth, codedHeight: source.codedHeight }, { timescale: source.timescale });
    const text = muxer.addSubtitleTrack({ language: "en" });
    muxer.addCues(text, [{ startUs: 0, endUs: 700_000, text: "one" }, { startUs: 700_000, endUs: 1_400_000, text: "two" }]);
    await muxer.copySamples(track, demuxer, source.id, 0, index.count, { atTicks: source.timescale / 2 });
    const { bytes, blob } = await muxer.finish();
    const made = await sublime.openDemuxer(blob ?? new Blob([bytes]));
    const found = made.tracks.find(({ kind }) => kind === "subtitle");
    const cues = plain(await made.cues(found.id));
    check(JSON.stringify(cues) === JSON.stringify([[0, 200_000, "one"], [200_000, 900_000, "two"]]) && found.edits.every(({ mediaTicks }) => mediaTicks === 0), `copySamples past a cue's start ${JSON.stringify(options)}: ${JSON.stringify(cues)} ${JSON.stringify(found.edits)}`);
    made.close();
  }
  demuxer.close();
}

// Matroska's Cues name the subtitles too, and a file opened by them alone
// takes none of those for the picture's key frames.
for (const format of ["webm", "mkv"]) {
  const keys = [];
  for (const subtitles of [[], [{ cues: CUES }]]) {
    const { bytes } = await mux(format, {}, subtitles);
    const demuxer = await sublime.openDemuxer(new Blob([bytes]), { index: "lazy" });
    keys.push([...(await demuxer.keyTimes(demuxer.tracks.find(({ kind }) => kind === "video").id)).pts].join());
    if (subtitles.length > 0) {
      const named = [...(await demuxer.keyTimes(demuxer.tracks.find(({ kind }) => kind === "subtitle").id)).pts];
      check(named.join() === "100,1000,1200", `${format}: the Cues name the subtitles at ${named}`);
    }
    demuxer.close();
  }
  check(keys[0] === keys[1] && keys[0] !== "", `${format}: key times ${keys[0]} are ${keys[1]} with subtitles`);
}

// `probe` tells the text that names chapters from subtitles.
{
  const chapters = [{ atUs: 0, title: "One" }, { atUs: 500_000, title: "Two" }];
  for (const [format, wanted] of [["mp4", "false,true"], ["mov", "false,true"], ["mkv", "false"]]) {
    const { bytes } = await mux(format, { chapters }, [{ cues: CUES }]);
    const { tracks } = await sublime.probe(new Blob([bytes]));
    check(tracks.filter(({ kind }) => kind === "subtitle").map(({ chapters }) => chapters).join() === wanted, `probe ${format}: ${JSON.stringify(tracks)}`);
    check(tracks.every((track) => track.kind === "subtitle" || !("chapters" in track)), `probe ${format}: only text has the field`);
  }
}

// What is refused, and how.
{
  const muxer = () => sublime.createMuxer("mp4", {});
  const failing = async (run) => { const made = muxer(); try { await run(made); await made.finish(); } finally { made.close(); } };
  check(await throws(() => failing((made) => made.addSubtitleTrack({ language: "not a language" })), "is not a language"), "a bad language");
  check(await throws(() => failing((made) => made.addSubtitleTrack({ codec: "ass" })), "text or webvtt"), "a bad codec");
  check(await throws(() => failing((made) => made.addSubtitleTrack({ lang: "en" })), 'no option "lang"'), "an unknown option");
  check(await throws(() => failing((made) => made.addCues(0, [])), "no subtitle track"), "cues for no track");
  check(await throws(() => failing((made) => made.addCues(made.addSubtitleTrack(), [{ startUs: 0, text: "x" }])), "startUs and endUs"), "a cue without an end");
  check(await throws(() => failing((made) => made.addCues(made.addSubtitleTrack(), [{ startUs: 0, endUs: 1 }])), "has text"), "a cue without text");
  check(await throws(() => failing((made) => made.addChunk(made.addSubtitleTrack(), new Uint8Array(4), { timestamp: 0, key: true })), "takes cues"), "a chunk for a subtitle track");
  check(await throws(() => failing(async (made) => {
    const track = made.addSubtitleTrack({ cues: [{ startUs: 5e6, endUs: 6e6, text: "late" }] });
    await made.addCues(track, [{ startUs: 1e6, endUs: 2e6, text: "early" }]);
  }), "in order of their start"), "cues that go back between calls");
  for (const [format, options, words] of [["m4a", {}, "no subtitles"], ["mov", { codec: "webvtt" }, "no WebVTT"]]) {
    check(await throws(async () => {
      const made = sublime.createMuxer(format, {});
      made.addSubtitleTrack(options);
      await made.finish();
    }, words), `${format} ${JSON.stringify(options)} is refused`);
  }
}

// Files, and a file's track as one.
{
  const decode = (bytes) => new TextDecoder().decode(bytes);
  const vtt = await sublime.convert(fixture("subtitle/cues.srt"), "srt", "vtt");
  check(vtt.status === "converted" && decode(vtt.bytes).startsWith("WEBVTT\n\n00:00:00.500 --> 00:00:01.250\nOne <i>slanted</i> &amp; <b>bold</b>\n"), `srt -> vtt: ${vtt.status} ${decode(vtt.bytes)}`);
  const srt = await sublime.convert(fixture("subtitle/cues.vtt"), "vtt", "srt");
  check(srt.status === "converted-with-loss" && decode(srt.bytes) === decode(fixture("subtitle/cues.srt")).trimEnd() + "\n\n", `vtt -> srt: ${srt.status} ${decode(srt.bytes)}`);
  const { bytes } = await mux("mkv", {}, [{ cues: CUES }, { cues: CUES.slice(2) }]);
  const second = await sublime.convert(bytes, "mkv", "srt", { subtitleTrack: 2 });
  check(decode(second.bytes) === "1\n00:00:01,200 --> 00:00:01,900\nZwölf 字幕\nin two lines\n\n", `the second track: ${second.message} ${decode(second.bytes)}`);
  const none = await sublime.convert(fixture("mp4/h264-aac.mp4"), "mp4", "srt");
  check(none.status === "failed" && none.message.includes("no subtitle track"), `no track: ${none.status} ${none.message}`);
}

// Subtitle files put into a video, by `convert` and by `remux`.
let putIn = 0;
{
  const srt = fixture("subtitle/cues.srt");
  const vtt = fixture("subtitle/cues.vtt");
  const ass = fixture("subtitle/cues.ass");
  const files = [
    { file: "film.en.srt", bytes: srt, name: "English, full", default: true },
    { file: "film.vtt", bytes: new TextDecoder().decode(vtt), language: "pt-BR", forced: true },
    { file: "film.fr.forced.ass", bytes: ass.buffer.slice(ass.byteOffset, ass.byteOffset + ass.length) },
  ];
  const videos = [
    ["mp4/h264-aac.mp4", "mp4", ["mp4", "mov", "mkv"]],
    ["mp4/h264-aac.mov", "mov", ["mp4", "mov", "mkv"]],
    ["containers/vp8-opus.webm", "webm", ["mp4", "mkv", "webm"]],
    ["containers/h264-aac-srt.mkv", "mkv", ["mp4", "mov", "mkv"]],
  ];
  for (const [name, from, targets] of videos) {
    const video = fixture(name);
    for (const to of targets) {
      const what = `${name} -> ${to} with subtitle files`;
      const options = { noSubtitles: true, subtitles: files };
      const whole = await sublime.convert(video, from, to, options);
      check(whole.status.startsWith("converted"), `${what}: ${whole.status} ${whole.message}`);
      const asFiles = files.map(({ bytes, file, ...rest }, at) => (
        at === 0 ? { bytes: new File([bytes], file), ...rest } : { bytes: new Blob([bytes]), file, ...rest }
      ));
      const sources = [["a File", new Blob([video])], ["read", { size: video.length, read: (offset, length) => video.subarray(offset, offset + length) }]];
      for (const [how, source] of sources) {
        const copied = await sublime.remux(source, from, to, { ...options, subtitles: asFiles });
        const bytes = new Uint8Array(copied.size);
        await copied.writeTo((piece, position) => { bytes.set(piece, position); });
        check(copied.status === whole.status, `${what} (${how}): ${copied.status} ${copied.message}`);
        check(Buffer.compare(bytes, whole.bytes) === 0, `${what} (${how}): remux wrote other bytes`);
        check(JSON.stringify(copied.losses) === JSON.stringify(whole.losses), `${what} (${how}): losses ${copied.losses} are not ${whole.losses}`);
        check(JSON.stringify(copied.warnings) === JSON.stringify(whole.warnings), `${what} (${how}): warnings ${copied.warnings} are not ${whole.warnings}`);
      }
      check(whole.losses.some((loss) => loss.startsWith("film.fr.forced.ass: ")), `${what}: the losses name the file: ${whole.losses}`);
      const demuxer = await sublime.openDemuxer(new Blob([whole.bytes]));
      const tracks = demuxer.tracks.filter(({ kind }) => kind === "subtitle");
      const said = tracks.map(({ language, name: title, default: shown, forced }) => [language, title, shown, forced].join("|"));
      check(tracks.length === 3 && said[0] === "eng|English, full|true|false" && /^(por|pt-BR)\|(SubtitleHandler)?\|false\|true$/.test(said[1]) && said[2].startsWith("fra|") && said[2].endsWith("|true"), `${what}: tracks ${said.join("; ")}`);
      const cues = await demuxer.cues(tracks[0].id);
      check(cues[0]?.startUs === 500_000 && cues[0]?.endUs === 1_250_000 && cues[0]?.text === "One slanted & bold", `${what}: cues ${JSON.stringify(cues[0])}`);
      demuxer.close();
      putIn += 1;
    }
  }
  const film = fixture("mp4/h264-aac.mp4");
  const refused = async (subtitles, words) => {
    check(await throws(() => sublime.convert(film, "mp4", "mkv", { subtitles }), words), `convert says "${words}"`);
    check(await throws(() => sublime.remux(new Blob([film]), "mp4", "mp4", { subtitles }), words), `remux says "${words}"`);
  };
  await refused({ file: "a.srt", bytes: srt }, "an array");
  await refused([srt], "has no");
  await refused([{ bytes: srt }], "subtitles[0] has no file");
  await refused([files[0], { file: "b.srt" }], "subtitles[1] (b.srt) has no bytes");
  await refused([{ file: "a.srt", bytes: srt, lang: "en" }], 'no option "lang"');
  await refused([{ file: "a.srt", bytes: 7 }], "subtitles[0] (a.srt) must be");
  check(await throws(() => sublime.convert(film, "mp4", "mkv", { subtitles: [{ file: "a.srt", bytes: new Blob([srt]) }] }), "only remux reads"), "convert of a Blob");
  for (const [subtitles, words] of [
    [[{ file: "a.srt", bytes: srt, language: "not a language" }], "a.srt: 'not a language' is not a language"],
    [[{ file: "a.txt", bytes: srt }], "a.txt: not a subtitle file this reads"],
  ]) {
    for (const to of ["mp4", "mov", "mkv"]) {
      for (const out of [await sublime.convert(film, "mp4", to, { subtitles }), await sublime.remux(new Blob([film]), "mp4", to, { subtitles })]) {
        check(out.status === "failed" && out.message.includes(words), `${to}: ${out.status} ${out.message}`);
      }
    }
  }
  const sound = await sublime.remux(new Blob([film]), "mp4", "m4a", { subtitles: files });
  check(sound.warnings.some((warning) => warning.startsWith("subtitles has no effect")), `into m4a: ${sound.warnings}`);
  const none = await sublime.convert(film, "mp4", "mp4", { subtitles: [] });
  check(none.status === "converted" && none.warnings.length === 0, `no files: ${none.status} ${none.message}`);
  const offered = (await sublime.formats()).find(({ id }) => id === "mp4").write_options.find(({ name }) => name === "subtitles");
  check(offered?.type === "files", `mp4 lists subtitles: ${JSON.stringify(offered)}`);
}

rmSync(work, { recursive: true });
if (failures.length > 0) {
  console.error(`subtitles (${mode ?? "plain"}) FAILED:\n${failures.join("\n")}`);
  process.exit(1);
}
console.log(`subtitles (${mode ?? "plain"}): ${CASES.length} muxers, other programs' tracks, files, ${putIn} videos given files${ffmpeg ? ", checked with ffmpeg" : ""}; passed`);
process.exit(0);
