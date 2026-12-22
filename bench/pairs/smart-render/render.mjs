// A smart render, checked: a stretch cut out of an H.264 file with
// B-frames, its whole groups of pictures copied (`Muxer.copySamples`) and
// the pieces around the cuts encoded again by another encoder, joined in
// one track, by hand:
//
//   node bench/pairs/smart-render/render.mjs <directory> [--module path] [--threads]
//
// Needs ffmpeg with libx264 and libopenh264. Makes in <directory> the
// source (a test picture with each frame's number in its top rows as eight
// blocks, and a sound with a click at every second), the edges, and the
// joined file in every form: parameter sets in band (`avc3`), a sample
// description for each encoder (`avc1`), each fast start, in pieces and as
// QuickTime, and Matroska. Then holds each file to what a cut must be:
//
// - ffmpeg decodes it without a word;
// - every copied frame is the source's to the bit, every edge frame the
//   edge's own, in order, none lost or twice (`framemd5`);
// - the frames are one frame's time apart, across the joins too;
// - the sound is the source's from the cut on, to the sample.
//
// The fragmented `avc1` files fail in ffmpeg, which does not follow a
// fragment's description, and so the run ends with 1: what each player made
// of each form is in DOCS/formats/mp4.md, "Two streams in one track".
// browser.mjs plays the files in a browser.
import { spawnSync } from "node:child_process";
import { mkdirSync, openAsBlob, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { Sublime } from "../../../wasm/sublime.js";
import { SublimeThreads } from "../../../wasm/sublime-threads.js";

const args = process.argv.slice(2);
const directory = resolve(args[0]);
const threaded = args.includes("--threads");
const root = resolve(new URL("../../..", import.meta.url).pathname);
const modulePath = args.includes("--module")
  ? args[args.indexOf("--module") + 1]
  : join(root, threaded ? "wasm/target/wasm32-wasip1-threads/fast/sublime_wasm.wasm" : "wasm/target/wasm32-unknown-unknown/release/sublime_wasm.wasm");
mkdirSync(directory, { recursive: true });
const module = new Uint8Array(readFileSync(modulePath));
const sublime = threaded ? await SublimeThreads.load(module, { threads: 2 }) : await Sublime.load(module);

const FRAMES_A_SECOND = 30;
const RATE = 48_000;
// The cut: 1.3 s to 7.7 s, in the middle of the first group and the fourth.
const IN = 39;
const OUT = 231;
const at = (name) => join(directory, name);
const run = (program, argv) => {
  const done = spawnSync(program, argv, { maxBuffer: 1 << 30 });
  if (done.status !== 0) {
    throw new Error(`${program} ${argv.join(" ")}\n${done.stderr}`);
  }
  return done;
};
const ffmpeg = (...argv) => run("ffmpeg", ["-v", "error", "-y", "-nostdin", ...argv]);

const numbered = "geq=lum='if(lt(Y,40),if(gte(mod(floor(N/pow(2,floor(X/40))),2),1),235,16),lum(X,Y))':cb='if(lt(Y,20),128,cb(X,Y))':cr='if(lt(Y,20),128,cr(X,Y))'";
ffmpeg(
  "-f", "lavfi", "-i", `testsrc2=size=320x240:rate=${FRAMES_A_SECOND}:duration=10,${numbered},format=yuv420p`,
  "-f", "lavfi", "-i", `aevalsrc='0.2*sin(2*PI*440*t)+0.7*lt(mod(t,1),0.005)':s=${RATE}:d=10`,
  "-c:v", "libx264", "-profile:v", "high", "-crf", "20", "-x264-params", "keyint=60:min-keyint=60:scenecut=0:bframes=3:ref=4:b-pyramid=normal",
  // No noise substitution: a decoder makes that noise up from where it started.
  "-c:a", "aac", "-b:a", "96k", "-aac_pns", "0", at("source.mp4"),
);
/** The edges of the cut, encoded from the source's own frames, first frame first. */
const edge = (name, from, to, encoder) => ffmpeg(
  "-i", at("source.mp4"), "-an", "-vf", `trim=start_frame=${from}:end_frame=${to},setpts=PTS-STARTPTS`, ...encoder, at(name),
);
const encoders = {
  // Other settings throughout: CAVLC, one reference, two B-frames.
  x264: ["-c:v", "libx264", "-profile:v", "high", "-crf", "16", "-x264-params", "cabac=0:ref=1:bframes=2:keyint=250:scenecut=0:b-pyramid=none"],
  // The encoder Chrome has.
  openh264: ["-c:v", "libopenh264", "-profile:v", "high", "-b:v", "3M", "-g", "250"],
};

const source = await openAsBlob(at("source.mp4"));
const demuxer = await sublime.openDemuxer(source);
const video = demuxer.tracks.find((track) => track.kind === "video");
const sound = demuxer.tracks.find((track) => track.kind === "audio");
const index = await demuxer.index(video.id);
const soundIndex = await demuxer.index(sound.id);
const frame = index.duration[0];

/** Joins the cut out of `source` with the edges of `encoder`: the file as bytes, and what `onData` was given. */
async function render({ format, sampleEntry, layout, edges }) {
  const pieces = [];
  let ranged = 0;
  const mux = sublime.createMuxer(format, {
    ...(layout ? { layout } : {}),
    ...(layout === "faststart" ? { reserve: 1 << 16 } : {}),
    chapters: [{ atUs: 0, title: "Head" }, { atUs: 3_000_000, title: "Middle" }],
    onData: (data, position) => {
      pieces.push([data, position]);
      ranged += data instanceof Uint8Array ? 0 : data.end - data.start;
    },
  });
  // "joined": one plain `avc1` description with the parameter sets of all
  // three streams, the edges' slices renumbered.
  const joins = new Map();
  let config = edges.head.tracks[0].config;
  if (sampleEntry === "joined") {
    let description = video.description;
    for (const piece of [edges.head, edges.tail]) {
      const join = sublime.joinDescriptions(description, piece.tracks[0].config);
      joins.set(piece, join);
      ({ description } = join);
    }
    config = { ...config, codec: video.codecString, description };
  }
  const picture = mux.addTrack(config, { timescale: index.timescale, sampleEntry: joins.size > 0 ? "avc1" : sampleEntry });
  const audio = mux.addTrack(
    { codec: sound.codecString, description: sound.description, sampleRate: sound.sampleRate, numberOfChannels: sound.channels },
    // The packet holding the cut and the one before it, which its decoder needs.
    { encoderDelay: startSkip() },
  );
  const add = async (piece, first) => {
    const join = joins.get(piece);
    const description = join ? 0 : mux.addDescription(picture, piece.tracks[0].config);
    for (const { data, sample } of await piece.demuxer.read(piece.tracks[0].id, 0, piece.index.count)) {
      const { dts, ptsOffset, flags, timescale, duration } = piece.index;
      const shown = (dts[sample] + ptsOffset[sample] - piece.index.startTicks) / timescale;
      const unit = join ? sublime.bitstream.renumberPps(data, join.ppsIds, { lengthSize: join.encoderLengthSize, to: join.lengthSize }) : data;
      await mux.addChunk(picture, unit, {
        timestamp: Math.round((first / FRAMES_A_SECOND + shown) * 1e6),
        duration: Math.round(duration[sample] / timescale * 1e6),
        type: flags[sample] & 1 ? "key" : "delta",
        description,
      });
    }
  };
  // The whole groups inside the cut.
  const shown = (sample) => (index.dts[sample] + index.ptsOffset[sample] - index.startTicks) / frame;
  const keys = [...index.keyframes].filter((sample) => shown(sample) >= IN && shown(sample) <= OUT);
  const [firstKey, lastKey] = [keys[0], keys.at(-1)];
  await add(edges.head, 0);
  // Group by group, the sound taking turns as an editor would give it.
  let ticks = (shown(firstKey) - IN) * frame;
  for (let group = 0; group + 1 < keys.length; group += 1) {
    ({ endTicks: ticks } = await mux.copySamples(picture, demuxer, video.id, keys[group], keys[group + 1] - keys[group], { atTicks: ticks }));
  }
  await add(edges.tail, shown(lastKey) - IN);
  await mux.copySamples(audio, demuxer, sound.id, firstPacket(), lastPacket() - firstPacket(), { atTicks: 0 });
  await mux.setPadding(audio, endPadding());
  const finished = await mux.finish();
  const file = new Uint8Array(finished.size);
  for (const [data, position] of pieces) {
    file.set(data instanceof Uint8Array ? data : new Uint8Array(await data.blob.slice(data.start, data.end).arrayBuffer()), position);
  }
  return { file, ranged, warnings: finished.warnings, copied: [shown(firstKey), shown(lastKey)] };
}
// The sound's cut, in the media's samples (its encoder's delay counted).
const from = () => soundIndex.startTicks + IN * RATE / FRAMES_A_SECOND;
const to = () => soundIndex.startTicks + OUT * RATE / FRAMES_A_SECOND;
const firstPacket = () => Math.floor(from() / 1024) - 1;
const lastPacket = () => Math.min(soundIndex.count, Math.ceil(to() / 1024) + 1);
const startSkip = () => from() - firstPacket() * 1024;
const endPadding = () => lastPacket() * 1024 - to();

const open = async (name) => {
  const opened = await sublime.openDemuxer(await openAsBlob(at(name)));
  const [track] = opened.tracks;
  const config = { codec: track.codecString, description: track.description, codedWidth: track.codedWidth, codedHeight: track.codedHeight };
  return { demuxer: opened, tracks: [{ id: track.id, config }], index: await opened.index(track.id) };
};
/** Each frame's checksum as ffmpeg decodes it, in the order shown, and its time in seconds. */
const frames = (path) => {
  const text = run("ffmpeg", ["-v", "error", "-nostdin", "-i", path, "-map", "0:v:0", "-fps_mode", "passthrough", "-f", "framemd5", "-"]);
  const rows = text.stdout.toString().split("\n");
  const [scale] = rows.filter((row) => row.startsWith("#tb 0")).map((row) => row.split(": ")[1].split("/").map(Number));
  return {
    said: text.stderr.toString().trim(),
    list: rows.filter((row) => row && !row.startsWith("#")).map((row) => {
      const fields = row.split(",").map((field) => field.trim());
      return { time: Number(fields[2]) * scale[0] / scale[1], sum: fields[5] };
    }),
  };
};
const samples = (path) => {
  const { stdout } = run("ffmpeg", ["-v", "error", "-nostdin", "-i", path, "-map", "0:a:0", "-f", "s16le", "-"]);
  return new Int16Array(stdout.buffer.slice(stdout.byteOffset, stdout.byteOffset + stdout.length));
};

const original = frames(at("source.mp4")).list;
const originalSound = samples(at("source.mp4")).subarray(IN * RATE / FRAMES_A_SECOND, OUT * RATE / FRAMES_A_SECOND);
const cases = [
  { format: "mp4", sampleEntry: "avc3", layout: "faststart" },
  { format: "mp4", sampleEntry: "avc1", layout: "faststart" },
  { format: "mp4", sampleEntry: "avc3", layout: "fragmented" },
  { format: "mp4", sampleEntry: "avc1", layout: "fragmented" },
  { format: "mov", sampleEntry: "avc3", layout: "end" },
  { format: "mov", sampleEntry: "avc1", layout: "end" },
  { format: "mkv", sampleEntry: "avc3" },
  { format: "mp4", sampleEntry: "joined", layout: "faststart" },
  { format: "mp4", sampleEntry: "joined", layout: "fragmented" },
  { format: "mov", sampleEntry: "joined", layout: "end" },
  { format: "mkv", sampleEntry: "joined" },
];
let failed = false;
for (const [encoder, settings] of Object.entries(encoders)) {
  edge(`head-${encoder}.mp4`, IN, 60, settings);
  edge(`tail-${encoder}.mp4`, 180, OUT, settings);
  const edges = { head: await open(`head-${encoder}.mp4`), tail: await open(`tail-${encoder}.mp4`) };
  const verdict = sublime.compatible(
    await sublime.parseVideoConfig(video.codecString, video.description),
    await sublime.parseVideoConfig(edges.head.tracks[0].config.codec, edges.head.tracks[0].config.description),
  );
  console.log(`# ${encoder}: ${JSON.stringify(verdict)}`);
  const headFrames = frames(at(`head-${encoder}.mp4`)).list;
  const tailFrames = frames(at(`tail-${encoder}.mp4`)).list;
  const expected = [...headFrames, ...original.slice(60, 180), ...tailFrames].map((each) => each.sum);
  for (const each of cases) {
    const name = `${encoder}-${each.sampleEntry}-${each.layout ?? "clusters"}.${each.format}`;
    const { file, ranged, warnings } = await render({ ...each, edges });
    writeFileSync(at(name), file);
    const { said, list } = frames(at(name));
    const wrong = [];
    if (said) {
      wrong.push(`ffmpeg says: ${said.split("\n").slice(0, 3).join(" | ")}`);
    }
    if (list.length !== OUT - IN) {
      wrong.push(`${list.length} frames, not ${OUT - IN}`);
    }
    const differ = expected.map((sum, number) => (list[number]?.sum === sum ? -1 : number)).filter((number) => number >= 0);
    if (differ.length > 0) {
      wrong.push(`${differ.length} frames differ, from ${differ[0]}`);
    }
    const uneven = list.findIndex((one, number) => Math.abs(one.time - list[0].time - number / FRAMES_A_SECOND) > 0.0011);
    if (uneven >= 0 || Math.abs(list[0]?.time ?? 1) > 0.0011) {
      wrong.push(`frame ${Math.max(uneven, 0)} is at ${list[Math.max(uneven, 0)]?.time}`);
    }
    // The sound: a fragmented file does not cut its end in ffmpeg.
    const heard = samples(at(name));
    let off = 0;
    for (let sample = 0; sample < originalSound.length; sample += 1) {
      off = Math.max(off, Math.abs((heard[sample] ?? 1e6) - originalSound[sample]));
    }
    if (off > 1) {
      wrong.push(`the sound differs by up to ${off}`);
    }
    failed ||= wrong.length > 0;
    console.log(`${wrong.length ? "FAIL" : "ok  "} ${name}: ${list.length} frames, ${file.length} bytes, ${ranged} as ranges${warnings.length ? `, warnings: ${warnings}` : ""}${wrong.length ? `\n     ${wrong.join("\n     ")}` : ""}`);
  }
}
process.exit(failed ? 1 : 0);
