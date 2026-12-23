// The push muxer as a video editor's export uses it, and the streaming AAC
// encoder beside it, through the module under node. Run from the
// repository root after scripts/check-wasm.sh has built the modules:
//   node wasm/muxer.mjs <sublime.wasm>            (the plain loader)
//   node wasm/muxer.mjs <sublime-threads.wasm> threads
// Each part names what it holds the muxer to: in a worker, the bytes it
// keeps, fast start going back once, the order chunks are written in,
// timescales and decode times, priming and padding, colour and shape,
// WebM's index, samples copied from a file beside an encoder's
// (copySamples), chapters and a cover, and createAudioEncoder against
// encodeAudio. Where ffprobe
// is installed, every file is also given to it (no errors, start times);
// SUBLIME_MEDIA_DUMP=<dir> leaves the files there.
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { Worker } from "node:worker_threads";
import { Sublime } from "./sublime.js";
import { estimateIndexBytes } from "./sublime-media.js";
import { SublimeThreads } from "./sublime-threads.js";

const [modulePath, mode] = process.argv.slice(2);
const threaded = mode === "threads";
const moduleBytes = new Uint8Array(readFileSync(modulePath));
const sublime = threaded ? await SublimeThreads.load(moduleBytes, { threads: 2 }) : await Sublime.load(moduleBytes);
const failures = [];
const check = (condition, what) => { if (!condition) failures.push(what); };
const fixture = (name) => new Uint8Array(readFileSync(`tests/fixtures/mp4/${name}`));
const same = (left, right) => left.length === right.length && left.every((byte, index) => byte === right[index]);
const dumpDirectory = process.env.SUBLIME_MEDIA_DUMP;
const scratch = mkdtempSync(`${process.env.TMPDIR ?? tmpdir()}/sublime-muxer-`);
const hasProbe = spawnSync("ffprobe", ["-version"]).status === 0;

/** The file's streams as ffprobe sees them, and what it complained of; null without ffprobe. */
const ffprobe = (name, bytes) => {
  if (dumpDirectory) {
    mkdirSync(dumpDirectory, { recursive: true });
    writeFileSync(`${dumpDirectory}/${threaded ? "threads-" : ""}${name}`, bytes);
  }
  if (!hasProbe) {
    return null;
  }
  const path = `${scratch}/${name}`;
  writeFileSync(path, bytes);
  const run = spawnSync("ffprobe", ["-v", "error", "-show_entries", "stream=codec_name,start_time,duration,time_base,nb_frames:format=duration", "-of", "json", path]);
  const decoded = spawnSync("ffmpeg", ["-v", "error", "-i", path, "-f", "null", "-"]);
  return {
    errors: (run.stderr.toString() + decoded.stderr.toString()).trim(),
    ...JSON.parse(run.stdout.toString() || "{}"),
  };
};

/** A fixture's packets as ffprobe lists them, with their bytes. */
const packets = (name) => {
  const bytes = fixture(`${name}.mp4`);
  const rows = new TextDecoder().decode(fixture(`${name}.packets.txt`)).trim().split("\n");
  const timescales = rows[0].split(" ").slice(1).map(Number);
  return rows.slice(1).map((row) => {
    const [stream, pts, dts, duration, size, offset, key] = row.split(" ").map(Number);
    return { stream, key, pts, dts, duration, scale: timescales[stream], data: bytes.subarray(offset, offset + size) };
  });
};
/** The payload of the first box of a type in a file, and where it starts. */
const boxAt = (bytes, type, from = 0) => {
  const needle = Buffer.from(type);
  const found = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.length).indexOf(needle, from);
  if (found < 4) {
    return null;
  }
  const size = new DataView(bytes.buffer, bytes.byteOffset).getUint32(found - 4);
  return { at: found - 4, payload: bytes.subarray(found + 4, found - 4 + size) };
};
const box = (bytes, type) => boxAt(bytes, type)?.payload ?? null;
const u32 = (bytes, at) => new DataView(bytes.buffer, bytes.byteOffset).getUint32(at);
const i32 = (bytes, at) => new DataView(bytes.buffer, bytes.byteOffset).getInt32(at);
const u16 = (bytes, at) => new DataView(bytes.buffer, bytes.byteOffset).getUint16(at);
/** A sink that keeps what `onData` is given, and counts the writes that go back. */
const sink = () => {
  const pieces = [];
  const state = {
    length: 0,
    backwards: 0,
    onData: (bytes, position) => {
      if (position < state.length) {
        state.backwards += 1;
      }
      pieces.push([bytes.slice(), position]);
      state.length = Math.max(state.length, position + bytes.length);
    },
    file: () => {
      const file = new Uint8Array(state.length);
      for (const [bytes, position] of pieces) {
        file.set(bytes, position);
      }
      return file;
    },
  };
  return state;
};

const clip = fixture("h264-aac.mp4");
const h264 = packets("h264-aac");
const video = h264.filter((packet) => packet.stream === 0);
const sound = h264.filter((packet) => packet.stream === 1);
const videoConfig = { codec: "avc1.64000a", codedWidth: 64, codedHeight: 64, description: box(clip, "avcC") };

// --- 1. In a worker: onData, nothing held but the index ---
{
  const script = `
    import { parentPort, workerData } from "node:worker_threads";
    const { Sublime } = await import(workerData.loader);
    const sublime = await Sublime.load(workerData.module);
    const mux = sublime.createMuxer("mp4", { video: workerData.config, onData: (bytes, position) => parentPort.postMessage({ bytes, position }) });
    for (const chunk of workerData.chunks) {
      mux.addChunk(0, chunk.data, { timestamp: chunk.timestamp, dts: chunk.decode, key: chunk.key });
    }
    const finished = mux.finish();
    parentPort.postMessage({ done: true, bytes: finished.bytes, size: finished.size });
  `;
  const plain = threaded ? new Uint8Array(readFileSync("wasm/target/wasm32-unknown-unknown/release/sublime_wasm.wasm")) : moduleBytes;
  const chunks = video.map((packet) => ({
    data: packet.data, key: packet.key === 1,
    timestamp: Math.round(packet.pts * 1e6 / packet.scale), decode: Math.round(packet.dts * 1e6 / packet.scale),
  }));
  const worker = new Worker(script, { eval: true, type: "module", workerData: { loader: new URL("./sublime.js", import.meta.url).href, module: plain, config: videoConfig, chunks } });
  const written = sink();
  const done = await new Promise((resolve, reject) => {
    worker.on("message", (message) => (message.done ? resolve(message) : written.onData(message.bytes, message.position)));
    worker.on("error", reject);
  });
  await worker.terminate();
  const file = written.file();
  check(done.bytes === null && done.size === file.length, `in a worker: finish returns no bytes with onData (${done.bytes}, ${done.size})`);
  const info = await sublime.probe(new Blob([file]));
  check(info.tracks[0].samples === 12, `in a worker: the file is whole: ${JSON.stringify(info.tracks)}`);
}

// What the module holds a chunk: two hours of 30 frames a second with
// AAC at 48 kHz taking turns, given as sizes (the bytes go straight to
// onData), measured by the module's memory. The plain loader only: the
// threaded one's memory is the worker's.
if (!threaded) {
  const before = sublime.exports.memory.buffer.byteLength;
  const mux = sublime.createMuxer("mp4", { tracks: [videoConfig, { codec: "mp4a.40.2", sampleRate: 48000, numberOfChannels: 2 }], onData() {} });
  const frames = 30 * 60 * 30;
  const data = new Uint8Array(1000);
  let chunks = 0;
  let audioAt = 0;
  for (let frame = 0; frame < frames; frame += 1) {
    const at = Math.round(frame * 1e6 / 30);
    mux.addChunk(0, data, { timestamp: at, key: frame % 60 === 0 });
    chunks += 1;
    while (audioAt * 1024 / 48000 * 1e6 <= at) {
      mux.addChunk(1, data.subarray(0, 300), { timestamp: Math.round(audioAt * 1024 / 48000 * 1e6) });
      audioAt += 1;
      chunks += 1;
    }
  }
  const grown = sublime.exports.memory.buffer.byteLength - before;
  mux.finish();
  const perChunk = grown / chunks;
  console.log(`muxer: ${chunks} chunks (half an hour, video and audio taking turns) grew the module by ${grown} bytes: ${perChunk.toFixed(1)} a chunk`);
  check(perChunk < 40, `the module holds a few bytes a chunk: ${perChunk}`);
}

// --- 2. Fast start through onData: back once, the room sized by estimateIndexBytes ---
for (const [reserve, fits] of [[undefined, true], [200, false]]) {
  const what = `fast start, reserve ${reserve ?? "estimated"}`;
  const estimate = estimateIndexBytes({ videoSamples: video.length, audioSamples: sound.length, reordered: true });
  check(estimate === sublime.estimateIndexBytes({ videoSamples: video.length, audioSamples: sound.length, reordered: true }), "estimateIndexBytes is on the loader too");
  const written = sink();
  const mux = sublime.createMuxer("mp4", { layout: "faststart", reserve: reserve ?? estimate, onData: written.onData });
  const v = mux.addTrack(videoConfig);
  const a = mux.addTrack({ codec: "mp4a.40.2", sampleRate: 22050, numberOfChannels: 1 });
  for (const packet of h264) {
    const micros = (ticks) => Math.round(ticks * 1e6 / packet.scale);
    mux.addChunk(packet.stream === 0 ? v : a, packet.data, { timestamp: micros(packet.pts), dts: micros(packet.dts), key: packet.key === 1 });
  }
  const finished = await mux.finish();
  const file = written.file();
  check(written.backwards === 1, `${what}: ${written.backwards} writes went back`);
  check(finished.layout === (fits ? "faststart" : "end") && finished.warnings.length === (fits ? 0 : 1), `${what}: layout ${finished.layout}, ${JSON.stringify(finished.warnings)}`);
  const moov = boxAt(file, "moov");
  check((moov.at < boxAt(file, "mdat").at) === fits, `${what}: the index is ${fits ? "first" : "last"}`);
  check(!fits || moov.payload.length + 8 <= estimate, `${what}: the index (${moov.payload.length + 8} bytes) fits the estimate (${estimate})`);
  const info = await sublime.probe(new Blob([file]));
  check(info.tracks.length === 2 && info.tracks[0].samples === 12, `${what}: ${JSON.stringify(info.tracks)}`);
  const probed = ffprobe(`faststart-${fits ? "room" : "short"}.mp4`, file);
  check(!probed || probed.errors === "", `${what}: ffprobe: ${probed?.errors}`);
}
// The estimate against the muxer's index for two hours taking turns
// chunk by chunk (the worst case it assumes): never short, not twice over.
if (!threaded) {
  const frames = 7200 * 30;
  const audio = Math.ceil(7200 * 48000 / 1024);
  const estimate = estimateIndexBytes({ videoSamples: frames, audioSamples: audio });
  const mux = sublime.createMuxer("mp4", { tracks: [videoConfig, { codec: "mp4a.40.2", sampleRate: 48000, numberOfChannels: 2 }], layout: "faststart", reserve: estimate, onData() {} });
  const data = new Uint8Array(1);
  let audioAt = 0;
  for (let frame = 0; frame < frames; frame += 1) {
    const at = Math.round(frame * 1e6 / 30);
    mux.addChunk(0, data, { timestamp: at, key: frame % 60 === 0 });
    while (audioAt < audio && audioAt * 1024 / 48000 * 1e6 <= at) {
      mux.addChunk(1, data, { timestamp: Math.round(audioAt * 1024 / 48000 * 1e6) });
      audioAt += 1;
    }
  }
  const finished = mux.finish();
  check(finished.layout === "faststart", `two hours fit the estimate of ${estimate} bytes: ${finished.layout} ${finished.warnings}`);
  console.log(`muxer: estimateIndexBytes for two hours (${frames} frames, ${audio} AAC packets, alternating): ${estimate} bytes`);
}

// --- 3. Order: chunks are written as they are added, a chunk a run ---
{
  const written = sink();
  const mux = sublime.createMuxer("mp4", { onData: written.onData });
  const v = mux.addTrack(videoConfig);
  const a = mux.addTrack({ codec: "mp4a.40.2", sampleRate: 22050, numberOfChannels: 1 });
  // All the video, then all the audio: two runs, two chunks.
  for (const packet of [...video, ...sound]) {
    const micros = (ticks) => Math.round(ticks * 1e6 / packet.scale);
    mux.addChunk(packet.stream === 0 ? v : a, packet.data, { timestamp: micros(packet.pts), dts: micros(packet.dts), key: packet.key === 1 });
  }
  await mux.finish();
  const file = written.file();
  const stco = box(file, "stco");
  const firstChunks = u32(stco, 4);
  check(firstChunks === 1, `a run of adds to one track is one chunk: ${firstChunks} chunks in the first track`);
  const media = Buffer.from(file).indexOf(Buffer.from(video[0].data));
  const audioFirst = Buffer.from(file).indexOf(Buffer.from(sound[0].data));
  check(media < audioFirst, "chunks are written in the order added, not by time");
}
// A track said to come that never does: the other's chunks are held, up to 64 MiB.
{
  const mux = sublime.createMuxer("mp4", { video: true, audio: true, onData() {} });
  const big = new Uint8Array(1 << 20);
  let refused = null;
  try {
    for (let index = 0; index < 80; index += 1) {
      await mux.addVideoChunk({ type: index === 0 ? "key" : "delta", timestamp: index * 33333, duration: 33333, byteLength: big.length, copyTo: (to) => to.set(big) }, index === 0 ? { decoderConfig: videoConfig } : {});
    }
  } catch (error) {
    refused = error.message;
  }
  check(refused && refused.includes("audio track said to come has not"), `chunks held for a track that never comes are bounded: ${refused}`);
  mux.close();
}

// --- 4. Timing: a timescale of 30000 for 29.97, decode times, a late start ---
{
  const written = sink();
  const mux = sublime.createMuxer("mp4", { onData: written.onData });
  const v = mux.addTrack(videoConfig, { timescale: 30000 });
  // The fixture's frames (B-frames: decoded two ahead) at 30000/1001 a
  // second, starting two seconds in, timed in microseconds as WebCodecs.
  const step = 1001 / 30000 * 1e6;
  const start = 2e6;
  for (const packet of video) {
    const frame = (ticks) => ticks / 1024;
    mux.addChunk(v, packet.data, {
      timestamp: Math.round(start + frame(packet.pts) * step), dts: Math.round(start + frame(packet.dts) * step),
      duration: Math.round(step), key: packet.key === 1,
    });
  }
  const finished = await mux.finish();
  const file = written.file();
  const mdhd = box(file, "mdhd");
  check(u32(mdhd, 12) === 30000, `the timescale asked for is the track's: ${u32(mdhd, 12)}`);
  const stts = box(file, "stts");
  check(u32(stts, 4) === 1 && u32(stts, 8) === 12 && u32(stts, 12) === 1001, `every frame lasts 1001 ticks: ${Buffer.from(stts).toString("hex")}`);
  const ctts = box(file, "ctts");
  check(ctts !== null, "decode times give a ctts");
  // One track alone starts where it starts: its first shown frame is
  // the movie's zero, its decoding a frame or two earlier, cut by the
  // edit's media time.
  const elst = box(file, "elst");
  check(elst !== null && u32(elst, 4) === 1 && i32(elst, 12) === 2 * 1001, `the reordering is cut with an edit: ${elst && Buffer.from(elst).toString("hex")}`);
  const probed = ffprobe("timing-2997.mp4", file);
  check(!probed || (probed.errors === "" && Math.abs(Number(probed.streams[0].start_time)) < 0.001 && probed.streams[0].time_base === "1/30000"), `timing: ffprobe: ${JSON.stringify(probed)}`);
  check(finished.warnings.length === 0, `timing: ${finished.warnings}`);
}
{
  // Video that starts a second after the audio gets an empty edit, not
  // a gap in its samples.
  const written = sink();
  const mux = sublime.createMuxer("mp4", { onData: written.onData });
  const v = mux.addTrack(videoConfig);
  const a = mux.addTrack({ codec: "mp4a.40.2", sampleRate: 22050, numberOfChannels: 1 });
  const entries = h264.map((packet) => ({ packet, at: Math.round(packet.dts * 1e6 / packet.scale) + (packet.stream === 0 ? 1e6 : 0) }))
    .sort((left, right) => left.at - right.at);
  for (const { packet } of entries) {
    const micros = (ticks) => Math.round(ticks * 1e6 / packet.scale) + (packet.stream === 0 ? 1e6 : 0);
    mux.addChunk(packet.stream === 0 ? v : a, packet.data, { timestamp: micros(packet.pts), dts: micros(packet.dts), key: packet.key === 1 });
  }
  await mux.finish();
  const file = written.file();
  const elst = box(file, "elst");
  // The first track's edits: an empty one (media time -1), then the media.
  check(elst && u32(elst, 4) === 2 && i32(elst, 12) === -1, `a late track starts with an empty edit: ${elst && Buffer.from(elst).toString("hex")}`);
  const probed = ffprobe("late-video.mp4", file);
  // The audio's first packet is shown at -1024/22050 s, the video's
  // first frame at 1 s: 1 + 1024/22050 s after the movie's start.
  check(!probed || (probed.errors === "" && Math.abs(Number(probed.streams[0].start_time) - (1 + 1024 / 22050)) < 0.002), `late video: ffprobe: ${JSON.stringify(probed)}`);
}

// --- 5 and S4. AAC from createAudioEncoder, with its priming and padding ---
{
  const sampleRate = 48000;
  const frames = 48000 * 2 + 777;
  const left = new Float32Array(frames);
  const right = new Float32Array(frames);
  for (let index = 0; index < frames; index += 1) {
    left[index] = Math.sin(index / sampleRate * 440 * 2 * Math.PI) * 0.5;
    right[index] = Math.sin(index / sampleRate * 554 * 2 * Math.PI) * 0.4;
  }
  const encoder = await sublime.createAudioEncoder("aac", { sampleRate, channels: 2, quality: 70 });
  check(encoder.encoderDelay === 1024 && encoder.frameSize === 1024, `the encoder's delay is 1024 samples: ${encoder.encoderDelay}, ${encoder.frameSize}`);
  check(encoder.config.codec === "mp4a.40.2" && same(encoder.config.description, [0x11, 0x90]) && encoder.config.sampleRate === 48000, `the encoder's config: ${JSON.stringify(encoder.config)}`);
  const made = [];
  // Pieces of odd lengths, as an audio graph renders them.
  for (let start = 0, piece = 1; start < frames; piece = (piece * 7 + 3) % 9000 + 1) {
    const end = Math.min(start + piece, frames);
    const packets = await encoder.encode([left.subarray(start, end), right.subarray(start, end)]);
    made.push(...packets);
    start = end;
  }
  const { packets: last, padding } = await encoder.finish();
  made.push(...last);
  check((made.length * 1024) === frames + 1024 + padding, `${made.length} packets of 1024 hold the delay, the samples and the padding (${padding})`);
  // The same samples through encodeAudio: the same packets, behind ADTS headers.
  const adts = await sublime.encodeAudio([left, right], { sampleRate, channels: 2 }, "aac", { quality: 70 });
  const units = [];
  for (let at = 0; at + 7 <= adts.bytes.length;) {
    const length = ((adts.bytes[at + 3] & 3) << 11) | (adts.bytes[at + 4] << 3) | (adts.bytes[at + 5] >> 5);
    units.push(adts.bytes.subarray(at + 7, at + length));
    at += length;
  }
  check(units.length === made.length && units.every((unit, index) => same(unit, made[index])), `createAudioEncoder writes encodeAudio's packets: ${units.length} and ${made.length}`);
  let refused = false;
  try {
    await sublime.createAudioEncoder("aac", { sampleRate: 47000, channels: 2 });
  } catch {
    refused = true;
  }
  check(refused, "an encoder at a rate AAC does not have is refused");
  for (const format of ["mp4", "m4a"]) {
    const written = sink();
    const mux = sublime.createMuxer(format, { onData: written.onData });
    const track = mux.addTrack(encoder.config, { encoderDelay: encoder.encoderDelay, padding: format === "m4a" ? padding : undefined });
    made.forEach((packet, index) => mux.addChunk(track, packet, { timestamp: Math.round(index * 1024 / sampleRate * 1e6), key: true }));
    if (format === "mp4") {
      // Known only at the encoder's end: given after the chunks.
      await mux.setPadding(track, padding);
    }
    await mux.finish();
    const file = written.file();
    const elst = box(file, "elst");
    check(elst && u32(elst, 4) === 1 && i32(elst, 12) === 1024 && u32(elst, 8) === frames && u32(box(file, "mvhd"), 12) === sampleRate, `${format}: the priming and padding are cut: ${elst && Buffer.from(elst).toString("hex")}`);
    const sgpd = box(file, "sgpd");
    check(sgpd && Buffer.from(sgpd.subarray(4, 8)).toString() === "roll" && u16(sgpd, 16) === 0xFFFF, `${format}: an AAC track has a roll group of -1`);
    const probed = ffprobe(`aac-primed.${format}`, file);
    check(!probed || (probed.errors === "" && Math.abs(Number(probed.streams[0].start_time)) < 0.001 && Math.abs(Number(probed.streams[0].duration) - frames / sampleRate) < 0.002), `${format}: ffprobe: ${JSON.stringify(probed)}`);
  }
}
// Opus in WebM: the delay is the pre-skip and the CodecDelay.
{
  const av1 = packets("av1-opus");
  const opus = av1.filter((packet) => packet.stream === 1);
  const written = sink();
  const mux = sublime.createMuxer("webm", { onData: written.onData });
  const track = mux.addTrack({ codec: "opus", sampleRate: 48000, numberOfChannels: 1 }, { encoderDelay: 312 });
  for (const packet of opus) {
    mux.addChunk(track, packet.data, { timestamp: Math.round(packet.pts * 1e6 / packet.scale), duration: Math.round(packet.duration * 1e6 / packet.scale), key: true });
  }
  await mux.finish();
  const file = written.file();
  const head = Buffer.from(file).indexOf(Buffer.from("OpusHead"));
  check(head > 0 && file[head + 10] + file[head + 11] * 256 === 312, "the OpusHead says the pre-skip given");
  // CodecDelay (0x56AA), 312 samples at 48 kHz in nanoseconds; SeekPreRoll (0x56BB) 80 ms.
  const delayAt = Buffer.from(file).indexOf(Buffer.from([0x56, 0xAA]));
  const preRollAt = Buffer.from(file).indexOf(Buffer.from([0x56, 0xBB]));
  const element = (at) => {
    const size = file[at + 2] & 0x7F;
    let value = 0;
    for (let index = 0; index < size; index += 1) {
      value = value * 256 + file[at + 3 + index];
    }
    return value;
  };
  check(delayAt > 0 && element(delayAt) === 6_500_000 && preRollAt > 0 && element(preRollAt) === 80_000_000, `WebM: CodecDelay ${delayAt > 0 && element(delayAt)}, SeekPreRoll ${preRollAt > 0 && element(preRollAt)}`);
  const probed = ffprobe("opus-delay.webm", file);
  check(!probed || probed.errors === "", `opus WebM: ffprobe: ${probed?.errors}`);
}

// --- 6. Colour, pixel shape, bit rates ---
{
  const written = sink();
  const mux = sublime.createMuxer("mp4", { onData: written.onData });
  const config = { ...videoConfig, colorSpace: { primaries: "bt709", transfer: "bt709", matrix: "bt709", fullRange: false }, displayAspectWidth: 128, displayAspectHeight: 64 };
  const v = mux.addTrack(config);
  for (const packet of video) {
    const micros = (ticks) => Math.round(ticks * 1e6 / packet.scale);
    mux.addChunk(v, packet.data, { timestamp: micros(packet.pts), dts: micros(packet.dts), key: packet.key === 1 });
  }
  await mux.finish();
  const file = written.file();
  const colr = box(file, "colr");
  check(colr && Buffer.from(colr.subarray(0, 4)).toString() === "nclx" && u16(colr, 4) === 1 && u16(colr, 6) === 1 && u16(colr, 8) === 1 && colr[10] === 0, `colr nclx from the colour space: ${colr && Buffer.from(colr).toString("hex")}`);
  const pasp = box(file, "pasp");
  check(pasp && u32(pasp, 0) === 2 && u32(pasp, 4) === 1, `pasp from the display aspect: ${pasp && Buffer.from(pasp).toString("hex")}`);
  const btrt = box(file, "btrt");
  const largest = Math.max(...video.map((packet) => packet.data.length));
  check(btrt && u32(btrt, 0) === largest && u32(btrt, 8) > 0 && u32(btrt, 4) >= u32(btrt, 8), `btrt: ${btrt && Buffer.from(btrt).toString("hex")}`);
  const probed = ffprobe("colour.mp4", file);
  check(!probed || probed.errors === "", `colour: ffprobe: ${probed?.errors}`);
  if (hasProbe) {
    const path = `${scratch}/colour.mp4`;
    const shown = JSON.parse(spawnSync("ffprobe", ["-v", "error", "-show_entries", "stream=color_primaries,color_transfer,color_space,color_range,sample_aspect_ratio", "-of", "json", path]).stdout.toString()).streams[0];
    check(shown.color_primaries === "bt709" && shown.color_space === "bt709" && shown.color_range === "tv" && shown.sample_aspect_ratio === "2:1", `ffprobe reads the colour and shape: ${JSON.stringify(shown)}`);
  }
  // Full range, BT.2020 and PQ, in QuickTime (nclc).
  const mov = sublime.createMuxer("mov");
  const track = mov.addTrack(videoConfig, { colorSpace: { primaries: "bt2020", transfer: "pq", matrix: "bt2020-ncl", fullRange: true } });
  mov.addChunk(track, video[0].data, { timestamp: 0, key: true });
  const movFile = (await mov.finish()).bytes;
  const nclc = box(movFile, "colr");
  check(nclc && Buffer.from(nclc.subarray(0, 4)).toString() === "nclc" && u16(nclc, 4) === 9 && u16(nclc, 6) === 16 && u16(nclc, 8) === 9, `MOV: colr nclc: ${nclc && Buffer.from(nclc).toString("hex")}`);
}

// --- 6b. The same in WebM and Matroska, read back, and by ffprobe ---
{
  const key = new Uint8Array([0x10, 2, 0, 0x9D, 1, 0x2A, 64, 0, 64, 0, 0, 0]);
  const made = async (format, extra, codec = "vp8") => {
    const mux = sublime.createMuxer(format);
    const track = mux.addTrack({ codec, codedWidth: 64, codedHeight: 64 }, extra);
    mux.addChunk(track, key, { timestamp: 0, duration: 40_000, key: true });
    return (await mux.finish()).bytes;
  };
  const read = async (bytes) => {
    const demuxer = await sublime.openDemuxer(new Blob([bytes]));
    const [track] = demuxer.tracks;
    demuxer.close();
    return track;
  };
  const hdr = { masteringDisplay: [0.68, 0.32, 0.265, 0.69, 0.15, 0.06, 0.3127, 0.329, 1000, 0.005], maxCll: 1000, maxFall: 400 };
  for (const [colorSpace, wanted] of [
    [{ primaries: "bt709", transfer: "bt709", matrix: "bt709", fullRange: false }, "1,1,1,false"],
    [{ primaries: "bt709", transfer: "iec61966-2-1", matrix: "rgb", fullRange: true }, "1,13,0,true"],
    // What is null or left out is not stated; a range left out is limited, as in MP4.
    [{ primaries: null, transfer: null, matrix: "smpte170m", fullRange: null }, "2,2,6,false"],
    [{ matrix: "bt709" }, "2,2,1,false"],
    [{ primaries: null, transfer: null, matrix: null, fullRange: true }, "2,2,2,true"],
    [{ primaries: null, transfer: null, matrix: null, fullRange: null }, null],
    [null, null],
  ]) {
    for (const format of ["webm", "mkv", "mp4"]) {
      const { colour } = await read(await made(format, { colorSpace }));
      const said = colour && [colour.primaries, colour.transfer, colour.matrix, colour.fullRange].join();
      check(said === wanted, `${format}: colour ${JSON.stringify(colorSpace)}: ${said}`);
    }
  }
  for (const format of ["webm", "mkv", "mp4"]) {
    const file = await made(format, { colorSpace: { primaries: "bt2020", transfer: "pq", matrix: "bt2020-ncl", fullRange: false }, hdr });
    const back = (await read(file)).hdr;
    const near = back?.masteringDisplay?.every((value, at) => Math.abs(value - hdr.masteringDisplay[at]) < 1e-4);
    check(back?.kind === "pq" && near && back.maxCll === 1000 && back.maxFall === 400, `${format}: high dynamic range: ${JSON.stringify(back)}`);
    if (hasProbe) {
      const path = `${scratch}/high.${format}`;
      writeFileSync(path, file);
      const shown = JSON.parse(spawnSync("ffprobe", ["-v", "error", "-show_streams", "-of", "json", path]).stdout.toString()).streams[0];
      check(shown.color_primaries === "bt2020" && shown.color_transfer === "smpte2084" && shown.color_space === "bt2020nc" && shown.color_range === "tv", `${format}: ffprobe reads the colour: ${JSON.stringify(shown)}`);
      const sides = (shown.side_data_list ?? []).map((side) => side.side_data_type).join();
      check(/Mastering display/.test(sides) && /Content light/.test(sides), `${format}: ffprobe reads the side data: ${sides}`);
    }
  }
  for (const [bad, wanted] of [[{ masteringDisplay: [1, 2] }, /ten numbers/], [{ masteringDisplay: Array(10).fill(-1) }, /mastering display/]]) {
    let said = "";
    try {
      await made("webm", { hdr: bad });
    } catch (error) {
      said = error.message;
    }
    check(wanted.test(said), `hdr refused: ${said}`);
  }
  // Samples copied: the track says the source's colour, or finish notes it.
  const source = await sublime.openDemuxer(new Blob([await made("webm", { colorSpace: { primaries: "bt709", transfer: "bt709", matrix: "bt709", fullRange: false } })]));
  const [picture] = source.tracks;
  for (const [colorSpace, noted] of [[picture.colour, 0], [undefined, 1]]) {
    const mux = sublime.createMuxer("webm");
    const track = mux.addTrack({ codec: "vp8", codedWidth: 64, codedHeight: 64 }, { colorSpace, hdr: picture.hdr });
    await mux.copySamples(track, source, picture.id, 0, 1, { atTicks: 0 });
    const { warnings, bytes } = await mux.finish();
    check(warnings.length === noted && (noted === 0 || /bt709.*states none/.test(warnings[0])), `copied: ${warnings}`);
    check(((await read(bytes)).colour === null) === (noted === 1), "copied: the colour read back");
  }
  source.close();
}

// --- 7. WebM through onData: the Cues and the duration written back at finish ---
{
  const av1 = packets("av1-opus");
  const written = sink();
  const mux = sublime.createMuxer("webm", { onData: written.onData });
  const v = mux.addTrack({ codec: "av01.0.00M.08", codedWidth: 64, codedHeight: 64 });
  const a = mux.addTrack({ codec: "opus", sampleRate: 48000, numberOfChannels: 1 });
  for (const packet of av1) {
    const micros = (ticks) => Math.round(ticks * 1e6 / packet.scale);
    mux.addChunk(packet.stream === 0 ? v : a, packet.data, { timestamp: micros(packet.pts), duration: micros(packet.duration), key: packet.key === 1 });
  }
  await mux.finish();
  const file = written.file();
  check(written.backwards >= 1, `WebM: finish goes back over the start: ${written.backwards}`);
  check(Buffer.from(file).indexOf(Buffer.from([0x1C, 0x53, 0xBB, 0x6B])) > 0, "WebM: the Cues are written");
  const probed = ffprobe("streamed.webm", file);
  check(!probed || (probed.errors === "" && Math.abs(Number(probed.format.duration) - 1) < 0.1), `WebM: ffprobe: ${JSON.stringify(probed)}`);
}

// --- 8. B-frames decoded before zero: every frame kept, sound in step ---
// The fixture's frames as an encoder with B-frames hands them out
// (Firefox's H.264 one): in decoding order, the first decoded two frames
// before the first shown. Its sound as an AAC encoder hands it out:
// timestamps from zero, the 1,024 samples of delay said with
// `encoderDelay`. Decode times given (below zero), and not given (worked
// out from the timestamps); each layout, and the tracks waited for.
{
  /** Each stream's packets as ffprobe lists them, in file order: pts in seconds. */
  const probePackets = (name, bytes) => {
    if (!hasProbe) {
      return null;
    }
    const path = `${scratch}/${name}`;
    writeFileSync(path, bytes);
    const run = spawnSync("ffprobe", ["-v", "error", "-show_entries", "packet=stream_index,pts_time", "-of", "json", path]);
    const listed = JSON.parse(run.stdout.toString() || "{}").packets ?? [];
    return [0, 1].map((stream) => listed.filter((packet) => packet.stream_index === stream).map((packet) => Number(packet.pts_time)));
  };
  const videoTimes = video.map((packet) => Math.round(packet.pts * 1e6 / packet.scale));
  const audioTimes = sound.map((packet) => Math.round((packet.pts + 1024) * 1e6 / packet.scale));
  // Taking turns by decode time, as encoders running side by side do;
  // when the tracks are waited for, the sound's encoder half a second
  // behind, so that frames are held (and put in order) before it comes.
  const order = (late) => h264.map((packet, index) => ({ packet, index, at: packet.dts / packet.scale + (packet.stream === 1 ? late : 0) }))
    .sort((left, right) => left.at - right.at || left.index - right.index);
  const audioConfig = { codec: "mp4a.40.2", sampleRate: 22050, numberOfChannels: 1 };
  const cases = [];
  for (const format of ["mp4", "mov"]) {
    for (const layout of ["end", "faststart", "fragmented"]) {
      for (const given of [true, false]) {
        cases.push({ format, layout, given, waited: false });
      }
    }
  }
  cases.push({ format: "mp4", layout: "faststart", given: false, waited: true });
  cases.push({ format: "mp4", layout: "fragmented", given: false, waited: true });
  cases.push({ format: "mkv", layout: "end", given: false, waited: false });
  cases.push({ format: "mkv", layout: "end", given: false, waited: true });
  const run = async ({ format, layout, given, waited }, what) => {
    const written = sink();
    const mux = sublime.createMuxer(format, {
      layout, fragmentDuration: 0.2, onData: written.onData, video: waited || undefined, audio: waited || undefined,
    });
    let v = 0;
    let a = 1;
    if (!waited) {
      v = mux.addTrack(videoConfig);
      a = mux.addTrack(audioConfig, { encoderDelay: 1024 });
    }
    let videoIndex = 0;
    let audioIndex = 0;
    for (const { packet } of order(waited ? 0.5 : 0)) {
      const micros = (ticks) => Math.round(ticks * 1e6 / packet.scale);
      if (packet.stream === 0) {
        const meta = { timestamp: videoTimes[videoIndex], duration: micros(packet.duration), type: packet.key === 1 ? "key" : "delta" };
        if (given) {
          meta.dts = micros(packet.dts);
        }
        if (waited) {
          // As a VideoEncoder's output callback is called: the chunk's
          // own timestamp, the config with the first.
          const chunk = { ...meta, byteLength: packet.data.length, copyTo: (target) => target.set(packet.data) };
          mux.addVideoChunk(chunk, videoIndex === 0 ? { decoderConfig: videoConfig } : {});
        } else {
          mux.addChunk(v, packet.data, meta);
        }
        videoIndex += 1;
      } else {
        const meta = { timestamp: audioTimes[audioIndex], duration: micros(packet.duration), type: "key" };
        if (waited) {
          const chunk = { ...meta, byteLength: packet.data.length, copyTo: (target) => target.set(packet.data) };
          mux.addAudioChunk(chunk, audioIndex === 0 ? { decoderConfig: audioConfig } : {});
        } else {
          mux.addChunk(a, packet.data, meta);
        }
        audioIndex += 1;
      }
    }
    const finished = await mux.finish();
    const file = written.file();
    // A delay AAC has in Matroska is one Firefox does not cut: said.
    const late = format === "mkv" && !waited;
    check(finished.warnings.length === (late ? 1 : 0) && (!late || /Firefox plays this sound 46 ms late/.test(finished.warnings[0])), `${what}: ${finished.warnings}`);
    const info = await sublime.probe(new Blob([file]));
    const samples = info.tracks.map((track) => track.samples);
    check(format === "mkv" || (samples[0] === video.length && samples[1] === sound.length), `${what}: every chunk is in the file: ${JSON.stringify(samples)}`);
    if (format !== "mkv") {
      const ctts = boxAt(file, "ctts");
      check(ctts === null || file[ctts.at + 8] === 0, `${what}: no composition offset below zero (ctts version 0)`);
    }
    const name = `b-frames-${format}-${layout}-${given ? "dts" : "derived"}${waited ? "-waited" : ""}.${format}`;
    const probed = ffprobe(name, file);
    if (probed) {
      const [videoStream, audioStream] = probed.streams;
      check(probed.errors === "", `${what}: ffmpeg decodes it cleanly: ${probed.errors}`);
      check(Number(videoStream.nb_frames ?? video.length) === video.length, `${what}: ffprobe counts every frame: ${videoStream.nb_frames}`);
      check(Math.abs(Number(videoStream.start_time)) < 0.001, `${what}: the picture starts at zero: ${videoStream.start_time}`);
      // The sound's first sample after the encoder's delay is at zero,
      // with the picture (tracks waited for are given no delay: there
      // the first packet is at zero).
      check(Math.abs(Number(audioStream.start_time)) < 0.001, `${what}: the sound starts with the picture: ${audioStream.start_time}`);
      const [shown, heard] = probePackets(name, file);
      const delay = waited ? 0 : 1024 / 22050;
      check(shown.length === video.length && shown.every((time, index) => Math.abs(time - videoTimes[index] / 1e6) < 0.001), `${what}: each frame is shown at its timestamp, in decoding order: ${shown}`);
      check(heard.length === sound.length && heard.every((time, index) => Math.abs(time - (audioTimes[index] / 1e6 - delay)) < 0.001), `${what}: each sound packet at its timestamp less the delay: ${heard}`);
    }
  };
  for (const each of cases) {
    const what = `B-frames (${each.format}, ${each.layout}, ${each.given ? "dts given" : "no dts"}${each.waited ? ", tracks waited for" : ""})`;
    try {
      await run(each, what);
    } catch (error) {
      check(false, `${what}: ${error.message}`);
    }
  }
}

// --- 8b. Gathered without onData: one buffer, handed over whole ---
for (const layout of ["faststart", "end"]) {
  const mux = sublime.createMuxer("mp4", { layout });
  const v = mux.addTrack(videoConfig);
  for (const packet of video) {
    const micros = (ticks) => Math.round(ticks * 1e6 / packet.scale);
    mux.addChunk(v, packet.data, { timestamp: micros(packet.pts), dts: micros(packet.dts), key: packet.key === 1 });
  }
  const finished = await mux.finish();
  const { bytes } = finished;
  check(bytes.byteLength === finished.size && bytes.buffer.byteLength === finished.size && !bytes.buffer.resizable, `gathered (${layout}): the file is the whole of a fixed buffer: ${bytes.byteLength}, ${bytes.buffer.byteLength}, ${finished.size}`);
  const info = await sublime.probe(new Blob([bytes]));
  check(info.tracks[0].samples === video.length, `gathered (${layout}): every frame: ${JSON.stringify(info.tracks)}`);
  const probed = ffprobe(`gathered-${layout}.mp4`, bytes);
  check(!probed || probed.errors === "", `gathered (${layout}): ffprobe: ${JSON.stringify(probed)}`);
}

// --- 9. encoderDelay on a video track: ignored, with a warning ---
// A video encoder primes nothing; an edit skipping the delay hid the
// first frame (the picture started a frame late).
for (const format of ["mp4", "mkv"]) {
  const written = sink();
  const mux = sublime.createMuxer(format, { onData: written.onData });
  const v = mux.addTrack(videoConfig, { encoderDelay: 1024 });
  for (const packet of video) {
    const micros = (ticks) => Math.round(ticks * 1e6 / packet.scale);
    mux.addChunk(v, packet.data, { timestamp: micros(packet.pts), dts: micros(packet.dts), duration: micros(packet.duration), key: packet.key === 1 });
  }
  const finished = await mux.finish();
  const file = written.file();
  check(finished.warnings.length === 1 && /encoderDelay/.test(finished.warnings[0]), `video encoderDelay (${format}): a warning says it was ignored: ${finished.warnings}`);
  const probed = ffprobe(`video-encoder-delay.${format}`, file);
  check(!probed || (probed.errors === "" && Math.abs(Number(probed.streams[0].start_time)) < 0.001), `video encoderDelay (${format}): the first frame is shown at zero: ${JSON.stringify(probed)}`);
  if (format === "mp4") {
    const elst = box(file, "elst");
    // The edit's media time is the reordering alone: two frames.
    const mdhd = box(file, "mdhd");
    const scale = u32(mdhd, 12);
    check(elst && i32(elst, 12) === Math.round(2 * 1024 / 12288 * scale), `video encoderDelay: the edit skips only the reordering: ${elst && Buffer.from(elst).toString("hex")}`);
  }
}

// --- 10. Samples copied from a file, joined to an encoder's chunks ---
// The source is 36 frames in closed groups of 12 with B-frames; the first
// eight frames before its second group come from another encode. Each
// joined file is held to the bytes of what went in, frame by frame, and
// ffmpeg decodes it. (bench/pairs/smart-render does the same with every
// decoded picture compared, and in browsers.)
const grouped = new Uint8Array(readFileSync("tests/fixtures/demux/h264-fragmented.mp4"));
const groupedDemuxer = await sublime.openDemuxer(new Blob([grouped]));
const [groupedVideo, groupedSound] = groupedDemuxer.tracks;
const groupedIndex = await groupedDemuxer.index(groupedVideo.id);
const headDemuxer = await sublime.openDemuxer(new Blob([readFileSync("tests/fixtures/demux/h264-edge.mp4")]));
const [headVideo] = headDemuxer.tracks;
const headIndex = await headDemuxer.index(headVideo.id);
const headPackets = await headDemuxer.read(headVideo.id, 0, headIndex.count);
const headConfig = { codec: headVideo.codecString, codedWidth: 64, codedHeight: 64, description: headVideo.description };
const whole = headPackets.length;
headDemuxer.close();
const throws = async (run) => {
  try {
    await run();
    return "";
  } catch (error) {
    return error.message;
  }
};
/** Adds the other encode's frames, their decode times left out, at the source's pace. */
const addHead = async (mux, track) => {
  for (const { sample: at, data } of headPackets) {
    const frame = (headIndex.dts[at] + headIndex.ptsOffset[at] - headIndex.startTicks) / headIndex.duration[0];
    await mux.addChunk(track, data, { timestamp: Math.round(frame * 1e6 / 12), duration: Math.round(1e6 / 12), key: (headIndex.flags[at] & 1) === 1 });
  }
};
const sample = groupedIndex.duration[0];
const own = sublime.bitstream.parameterSets("avc1", groupedVideo.description).units;
const headSets = sublime.bitstream.parameterSets("avc1", headConfig.description).units;
/** The NAL units of a sample. */
const unitsOf = (bytes) => {
  const units = [];
  for (let at = 0; at < bytes.length; at += 4 + u32(bytes, at)) {
    units.push(bytes.subarray(at + 4, at + 4 + u32(bytes, at)));
  }
  return units;
};
for (const [format, sampleEntry, layout, streamed] of [
  ["mp4", "avc3", "faststart", false], ["mp4", "avc3", "end", true], ["mp4", "avc3", "fragmented", true],
  ["mov", "avc3", "faststart", false], ["mkv", "avc3", undefined, true],
  ["mp4", undefined, "faststart", false], ["mp4", undefined, "end", true],
]) {
  const name = `copied (${format}, ${sampleEntry ?? "avc1"}, ${layout ?? "clusters"})`;
  const pieces = [];
  const mux = sublime.createMuxer(format, {
    ...(layout ? { layout } : {}),
    ...(streamed ? { onData: (data, position) => pieces.push([data, position]) } : {}),
  });
  const track = mux.addTrack(headConfig, { timescale: groupedIndex.timescale, sampleEntry });
  const audio = mux.addTrack({ codec: groupedSound.codecString, description: groupedSound.description, sampleRate: groupedSound.sampleRate, numberOfChannels: groupedSound.channels });
  await addHead(mux, track);
  const first = await mux.copySamples(track, groupedDemuxer, groupedVideo.id, 12, 12, { atTicks: whole * sample });
  check(first.endTicks === (whole + 12) * sample, `${name}: the copy ends where its last frame does: ${first.endTicks}`);
  await mux.copySamples(track, groupedDemuxer, groupedVideo.id, 24, 12, { atTicks: first.endTicks });
  const soundIndex = await groupedDemuxer.index(groupedSound.id);
  await mux.copySamples(audio, groupedDemuxer, groupedSound.id, 0, soundIndex.count, { atTicks: 0 });
  const finished = await mux.finish();
  let file;
  const ranges = pieces.filter(([data]) => !(data instanceof Uint8Array));
  if (streamed) {
    file = new Uint8Array(finished.size);
    for (const [data, position] of pieces) {
      file.set(data instanceof Uint8Array ? data : new Uint8Array(await data.blob.slice(data.start, data.end).arrayBuffer()), position);
    }
    check(finished.bytes === null && finished.blob === null, `${name}: with onData finish gives no file`);
    check(ranges.every(([data, position]) => data.position === position), `${name}: a range says where it belongs`);
    check(layout === "end" ? ranges.length > 0 : ranges.length === 0, `${name}: ${ranges.length} ranges of the source`);
  } else {
    check(finished.bytes === null && finished.blob instanceof Blob && finished.blob.size === finished.size, `${name}: the file is a Blob: ${finished.blob?.size} of ${finished.size}`);
    file = new Uint8Array(await finished.blob.arrayBuffer());
  }
  check(finished.warnings.some((said) => said.includes("several sample descriptions")) === !sampleEntry, `${name}: warnings: ${finished.warnings}`);
  const probed = ffprobe(`copied-${sampleEntry ?? "avc1"}-${layout ?? "clusters"}.${format}`, file);
  check(!probed || probed.errors === "" || (!sampleEntry && layout === "fragmented"), `${name}: ffprobe: ${JSON.stringify(probed)}`);
  if (sampleEntry && format !== "mkv") {
    const joined = await sublime.openDemuxer(new Blob([file]));
    const [out] = joined.tracks;
    const index = await joined.index(out.id);
    check(out.codecString.startsWith("avc3.") && index.count === whole + 24, `${name}: ${out.codecString}, ${index.count} samples`);
    const shown = [...index.dts].map((dts, at) => (dts + index.ptsOffset[at] - index.startTicks) / sample).sort((left, right) => left - right);
    check(shown.every((time, at) => time === at), `${name}: every frame at its time: ${shown}`);
    const packetsOut = await joined.read(out.id, 0, index.count);
    const packetsIn = await groupedDemuxer.read(groupedVideo.id, 12, 24);
    for (const { sample: at, data } of packetsOut) {
      const from = at < whole ? headPackets[at].data : packetsIn[at - whole].data;
      const sets = index.flags[at] & 1 ? (at < whole ? headSets : own) : [];
      const units = unitsOf(data);
      const expected = [...sets, ...unitsOf(from)];
      check(units.length === expected.length && units.every((unit, place) => same(unit, expected[place])), `${name}: sample ${at} is the one given${sets.length ? ", its parameter sets before it" : ""}`);
    }
    joined.close();
  } else if (!sampleEntry) {
    const stsd = box(file, "stsd");
    const stsc = box(file, "stsc");
    const rows = Array.from({ length: u32(stsc, 4) }, (_, row) => u32(stsc, 8 + row * 12 + 8));
    check(u32(stsd, 4) === 2 && rows[0] === 1 && rows.at(-1) === 2, `${name}: two descriptions, the copied samples on the second: ${u32(stsd, 4)}, ${rows}`);
  }
}
{
  // A source that is not a Blob: its samples are read, and the file is bytes.
  const source = { size: grouped.length, read: (offset, length) => grouped.subarray(offset, offset + length) };
  const demuxer = await sublime.openDemuxer(source);
  const mux = sublime.createMuxer("mp4", { faststart: true });
  const track = mux.addTrack({ codec: groupedVideo.codecString, description: groupedVideo.description, codedWidth: 64, codedHeight: 64 });
  await mux.copySamples(track, demuxer, groupedVideo.id, 0, 12, { atTicks: 0 });
  const finished = await mux.finish();
  check(finished.bytes instanceof Uint8Array && finished.blob === null && finished.warnings.length === 0, `copied from a reader: the file is bytes: ${finished.warnings}`);
  const probed = ffprobe("copied-reader.mp4", finished.bytes);
  check(!probed || (probed.errors === "" && Number(probed.streams[0].nb_frames) === 12), `copied from a reader: ${JSON.stringify(probed)}`);
  demuxer.close();
}
{
  // What a copy refuses, by name, and leaves the muxer usable after.
  const openGroups = await sublime.openDemuxer(new Blob([readFileSync("tests/fixtures/demux/h264-open.mp4")]));
  const [openVideo] = openGroups.tracks;
  const mux = sublime.createMuxer("mp4");
  const track = mux.addTrack(headConfig, { timescale: groupedIndex.timescale, sampleEntry: "avc3" });
  const copy = (...given) => throws(() => mux.copySamples(track, ...given));
  const refusals = [
    [/closed group/, await copy(openGroups, openVideo.id, 12, 12, { atTicks: 0 })],
    [/closed group/, await copy(groupedDemuxer, groupedVideo.id, 13, 2, { atTicks: 0 })],
    [/whole number/, await copy(groupedDemuxer, groupedVideo.id, 12, 12)],
    [/no track/, await copy(groupedDemuxer, 99, 12, 12, { atTicks: 0 })],
    [/not converted/, await copy(groupedDemuxer, groupedSound.id, 0, 1, { atTicks: 0 })],
    [/36 samples/, await copy(groupedDemuxer, groupedVideo.id, 24, 13, { atTicks: 0 })],
    [/count at least/, await copy(groupedDemuxer, groupedVideo.id, 24, 0, { atTicks: 0 })],
  ];
  await addHead(mux, track);
  refusals.push([/already has a chunk/, await copy(groupedDemuxer, groupedVideo.id, 12, 12, { atTicks: sample })]);
  const copying = mux.copySamples(track, groupedDemuxer, groupedVideo.id, 12, 12, { atTicks: whole * sample });
  refusals.push([/await copySamples/, await throws(() => mux.finish())]);
  refusals.push([/await copySamples/, await throws(() => mux.addChunk(track, headPackets[0].data, { timestamp: 9e6, key: true }))]);
  await copying;
  refusals.push([/shown among them/, await throws(() => mux.addChunk(track, headPackets[0].data, { timestamp: 1e6, key: true }))]);
  refusals.push([/no description 7/, await throws(() => mux.addChunk(track, headPackets[0].data, { timestamp: 9e6, key: true, description: 7 }))]);
  const webm = sublime.createMuxer("mkv", { video: headConfig });
  refusals.push([/one configuration/, await throws(() => webm.addDescription(0, { ...headConfig, description: groupedVideo.description }))]);
  webm.close();
  for (const [wanted, said] of refusals) {
    check(wanted.test(said), `copySamples refuses: ${wanted}, said "${said}"`);
  }
  const finished = await mux.finish();
  const info = await sublime.probe(finished.blob);
  check(info.tracks[0].samples === whole + 12, `after refusals the file is whole: ${JSON.stringify(info.tracks)}`);
  openGroups.close();
}
groupedDemuxer.close();

// --- 11. What a config says, two compared, and the bitstream helpers ---
{
  const { annexBToLengthPrefixed, lengthPrefixedToAnnexB, insertParameterSets, stripUnits } = sublime.bitstream;
  const parsed = await sublime.parseVideoConfig(videoConfig.codec, videoConfig.description);
  const wanted = { codec: "h264", profile: "High", level: 1, bitDepth: 8, chroma: "420", width: 64, height: 64, pixelAspect: [1, 1], interlaced: false, entropy: "cabac", pocType: 0, spsId: 0, ppsId: 0, lengthSize: 4 };
  for (const [key, value] of Object.entries(wanted)) {
    check(JSON.stringify(parsed[key]) === JSON.stringify(value), `parseVideoConfig: ${key} is ${JSON.stringify(parsed[key])}`);
  }
  for (const [file, codec] of [["hevc-hdr10", "hevc"], ["av1", "av1"], ["vp9", "vp9"]]) {
    const demuxer = await sublime.openDemuxer(new Blob([readFileSync(`tests/fixtures/demux/${file}.mp4`)]));
    const [track] = demuxer.tracks;
    const config = await sublime.parseVideoConfig(track.codecString, track.description);
    check(config.codec === codec && config.bitDepth === track.bitDepth && config.codecString === track.codecString, `parseVideoConfig: ${file}: ${JSON.stringify(config)}`);
    const verdict = sublime.compatible(parsed, config);
    check(!verdict.same && verdict.differences.some((said) => said === `codec: h264 and ${codec}`), `compatible: ${JSON.stringify(verdict)}`);
    for (let end = 1; end < track.description.length; end += 1) {
      const said = await throws(() => sublime.parseVideoConfig(track.codecString, track.description.slice(0, end)));
      check(!/unreachable|out of bounds/.test(said), `parseVideoConfig: ${file} cut to ${end}: ${said}`);
    }
    demuxer.close();
  }
  check(sublime.compatible(parsed, { ...parsed, level: 4, refFrames: 1 }).same, "compatible: a level is no obstacle");
  const wide = sublime.compatible(parsed, { ...parsed, width: 128, colour: { primaries: 1, transfer: 1, matrix: 1, fullRange: false } });
  check(wide.differences.join("; ") === "size: 64x64 and 128x64; colour: not stated and bt709, limited range", `compatible: ${wide.differences.join("; ")}`);
  for (const [codec, description] of [["avc1.64000a", videoConfig.description.slice(0, 9)], ["avc1.64000a", undefined], ["opus", videoConfig.description]]) {
    check(await throws(() => sublime.parseVideoConfig(codec, description)) !== "", `parseVideoConfig refuses ${codec} with ${description?.length} bytes`);
  }

  const key = video[0].data;
  check(same(annexBToLengthPrefixed(lengthPrefixedToAnnexB(key)), key), "Annex B and back is the same access unit");
  const delimiter = Uint8Array.of(0, 0, 0, 2, 9, 0xF0);
  const delimited = new Uint8Array([...delimiter, ...key]);
  const carrying = insertParameterSets("avc1", delimited, videoConfig.description);
  check(unitsOf(carrying).slice(0, 3).map((unit) => unit[0] & 31).join() === "9,7,8", "parameter sets go after the delimiter");
  const bare = stripUnits("avc1", carrying, { parameterSets: true });
  check(unitsOf(bare).every((unit) => [1, 5].includes(unit[0] & 31)), "stripUnits leaves the picture");
  check(same(bare, stripUnits("h264", key)), "stripUnits leaves the picture as it was");
  const implied = await sublime.videoDescription("avc1.64000a", lengthPrefixedToAnnexB(carrying));
  check(same(implied, videoConfig.description), "videoDescription makes the record the file has");
  for (let end = 0; end < 80; end += 1) {
    // Cut anywhere: an error or an answer, never a hang.
    await throws(() => stripUnits("avc1", carrying.subarray(0, end)));
    await throws(() => insertParameterSets("hvc1", carrying, carrying.subarray(0, end)));
    await throws(() => insertParameterSets("avc1", carrying, videoConfig.description.subarray(0, end)));
    await throws(() => sublime.videoDescription("hvc1", carrying.subarray(0, end)));
  }
  check(await throws(() => annexBToLengthPrefixed(Uint8Array.of(1, 2, 3))) !== "", "bytes without a start code are refused");
}

// --- 12. Chapters and a cover ---
{
  const cover = new Uint8Array(readFileSync("tests/fixtures/png/basn2c08.png"));
  const chapters = [{ atUs: 0, title: "Opening" }, { atUs: 250_000, title: "Zwölf\nUhr" }];
  for (const [format, layout] of [["mp4", "faststart"], ["mp4", "fragmented"], ["mov", "end"], ["mkv"]]) {
    const name = `chapters (${format}, ${layout ?? "clusters"})`;
    const mux = sublime.createMuxer(format, { ...(layout ? { layout } : {}), chapters, cover: { bytes: cover, mime: "image/png" }, video: headConfig });
    await addHead(mux, 0);
    const { bytes, warnings } = await mux.finish();
    check(warnings.some((said) => said.includes("cover")) === (format === "mov"), `${name}: warnings: ${warnings}`);
    check(format === "mov" || Buffer.from(bytes).includes(Buffer.from(cover)), `${name}: the cover is in the file`);
    const probed = ffprobe(`chapters-${layout ?? "clusters"}.${format}`, bytes);
    check(!probed || probed.errors === "", `${name}: ffprobe: ${JSON.stringify(probed)}`);
    if (probed) {
      const run = spawnSync("ffprobe", ["-v", "error", "-show_chapters", "-of", "json", `${scratch}/chapters-${layout ?? "clusters"}.${format}`]);
      const said = JSON.parse(run.stdout.toString()).chapters.map((chapter) => `${Number(chapter.start_time)} ${chapter.tags.title}`);
      check(said.join("|") === "0 Opening|0.25 Zwölf Uhr", `${name}: ffprobe reads ${said.join("|")}`);
    }
  }
  const said = await throws(async () => {
    const mux = sublime.createMuxer("mp4", { cover: { bytes: Uint8Array.of(1, 2, 3) }, video: headConfig });
    await mux.finish();
  });
  check(/JPEG or a PNG/.test(said), `a cover that is no picture is refused: ${said}`);
}

// --- 13. Samples copied out of the containers without an index ---
// The demuxer's packets of a Matroska, WebM or transport stream file into
// an MP4: from ranges of the file where they are runs of it, read through
// the module where they are not (stripped, deflated, PES packets), a
// transport stream's length-prefixed. Then AAC of this module's encoder
// beside the copied pictures.
const tone = async (sampleRate, frames) => {
  const encoder = await sublime.createAudioEncoder("aac", { sampleRate, channels: 1, quality: 70 });
  const made = await encoder.encode([Float32Array.from({ length: frames }, (_, index) => Math.sin(index / sampleRate * 440 * 2 * Math.PI) * 0.5)]);
  const { packets: last, padding } = await encoder.finish();
  return { encoder, packets: [...made, ...last], padding };
};
for (const [name, direct] of [
  ["h264-aac.mkv", true], ["h264-stripped.mkv", false], ["h264-adts.ts", false], ["hevc-adts.ts", false],
  ["hevc-opus.mkv", true], ["vp9-opus.webm", true], ["av1-opus.webm", true], ["laced-groups.mkv", false],
]) {
  for (const layout of ["end", "faststart", "fragmented"]) {
    const what = `copied from ${name} (${layout})`;
    const demuxer = await sublime.openDemuxer(new Blob([readFileSync(`tests/fixtures/demux/${name}`)]), { index: "lazy" });
    const picture = demuxer.tracks.find((track) => track.kind === "video");
    const index = await demuxer.index(picture.id);
    check(index.offset.every((offset) => offset >= 0) === direct, `${what}: its samples are ${direct ? "" : "not "}runs of the file`);
    const first = index.keyframes[0];
    // An open group is not where a copy may start; to the end from there.
    const count = index.count - first;
    let ranges = 0;
    const written = sink();
    const pieces = [];
    const mux = sublime.createMuxer("mp4", { layout, onData: (data, position) => {
      ranges += data instanceof Uint8Array ? 0 : 1;
      pieces.push([data, position]);
    } });
    const track = mux.addTrack(
      { codec: picture.codecString, description: picture.description ?? undefined, codedWidth: picture.codedWidth, codedHeight: picture.codedHeight },
      { timescale: 90_000 },
    );
    const { encoder, packets: spoken, padding } = await tone(48_000, 48_000);
    const audio = mux.addTrack(encoder.config, { encoderDelay: encoder.encoderDelay });
    const { endTicks } = await mux.copySamples(track, demuxer, picture.id, first, count, { atTicks: 0 });
    for (const [at, packet] of spoken.entries()) {
      await mux.addChunk(audio, packet, { timestamp: Math.round(at * 1024 / 48_000 * 1e6), key: true });
    }
    await mux.setPadding(audio, padding);
    const finished = await mux.finish();
    for (const [data, position] of pieces) {
      written.onData(data instanceof Uint8Array ? data : new Uint8Array(await data.blob.slice(data.start, data.end).arrayBuffer()), position);
    }
    const file = written.file();
    check((ranges > 0) === (direct && layout !== "fragmented"), `${what}: ${ranges} ranges of the source`);
    check(finished.warnings.length === 0, `${what}: ${finished.warnings}`);
    const joined = await sublime.openDemuxer(new Blob([file]));
    const [out, heard] = joined.tracks;
    const copied = await joined.index(out.id);
    check(copied.count === count && heard.encoderDelay === 1024 && heard.padding === padding, `${what}: ${copied.count} samples of ${count}, sound ${heard.encoderDelay}, ${heard.padding} (${padding})`);
    const [before, after] = [await demuxer.read(picture.id, first, count), await joined.read(out.id, 0, count)];
    check(after.every(({ data }, at) => same(data, before[at].data)), `${what}: every packet is the source's`);
    const shown = (from, at, start) => (from.dts[at] + from.ptsOffset[at] - start) / from.timescale;
    const zero = index.dts[first] + index.ptsOffset[first];
    const off = Math.max(...after.map((_, at) => Math.abs(shown(copied, at, copied.startTicks) - shown(index, first + at, zero))));
    check(off <= 0.5 / 90_000 + 1e-9, `${what}: every picture at the source's time, to half a tick: ${off}`);
    check(endTicks > Math.max(...after.map((_, at) => shown(copied, at, copied.startTicks) * 90_000)), `${what}: it ends after its last picture: ${endTicks}`);
    const probed = ffprobe(`from-${name}-${layout}.mp4`, file);
    check(!probed || probed.errors === "", `${what}: ffprobe: ${JSON.stringify(probed)}`);
    joined.close();
    demuxer.close();
  }
}

// The delay and the padding are samples, whatever the track counts in.
for (const timescale of [24_000, 96_000, 1_000_000]) {
  const { encoder, packets: spoken, padding } = await tone(48_000, 48_000);
  const mux = sublime.createMuxer("mp4");
  const track = mux.addTrack(encoder.config, { timescale, encoderDelay: encoder.encoderDelay });
  for (const [at, packet] of spoken.entries()) {
    await mux.addChunk(track, packet, { timestamp: at * 1024 / 48_000 * 1e6, key: true });
  }
  await mux.setPadding(track, padding);
  const { bytes } = await mux.finish();
  const demuxer = await sublime.openDemuxer(new Blob([bytes]));
  const [heard] = demuxer.tracks;
  check(heard.timescale === timescale && heard.encoderDelay === 1024 && Math.abs(heard.padding - padding) <= 1, `AAC counted at ${timescale}: ${heard.encoderDelay}, ${heard.padding} (${padding})`);
  demuxer.close();
}

// --- 14. AAC in Matroska: the delay and the padding ---
// CodecDelay and DiscardPadding, as Opus's: the sound starts with the
// picture and ends to the sample, in the demuxer's words and ffmpeg's
// (and Chrome's; Firefox passes over both, and finish says so).
{
  const [sampleRate, frames] = [48_000, 48_000 + 300];
  const { encoder, packets: spoken, padding } = await tone(sampleRate, frames);
  for (const extra of [0, 1024]) {
    const written = sink();
    const mux = sublime.createMuxer("mkv", { onData: written.onData });
    const track = mux.addTrack(encoder.config, { encoderDelay: encoder.encoderDelay });
    for (const [at, packet] of [...spoken, ...(extra ? [spoken.at(-1)] : [])].entries()) {
      await mux.addChunk(track, packet, { timestamp: Math.round(at * 1024 / sampleRate * 1e6), key: true });
    }
    await mux.setPadding(track, padding + extra);
    const { warnings } = await mux.finish();
    const file = written.file();
    const demuxer = await sublime.openDemuxer(new Blob([file]));
    const [heard] = demuxer.tracks;
    const { count } = await demuxer.index(heard.id);
    check(warnings.length === 1 && /Firefox/.test(warnings[0]) && count === spoken.length && heard.encoderDelay === 1024 && heard.padding === padding, `AAC in Matroska (${extra}): ${count} packets of ${spoken.length}, ${heard.encoderDelay}, ${heard.padding} (${padding}) ${warnings}`);
    demuxer.close();
    const probed = ffprobe(`aac-delay-${extra}.mkv`, file);
    if (probed) {
      const pcm = spawnSync("ffmpeg", ["-v", "error", "-i", `${scratch}/aac-delay-${extra}.mkv`, "-f", "s16le", "-"], { maxBuffer: 1 << 24 }).stdout;
      check(probed.errors === "" && pcm.length === frames * 2, `AAC in Matroska (${extra}): ffmpeg decodes ${pcm.length / 2} samples of ${frames}: ${probed.errors}`);
    }
  }
  // The picture going on for long after the sound: the chunks the padding
  // lies in are written before it is known, and finish says so.
  const mux = sublime.createMuxer("mkv", {});
  const track = mux.addTrack(videoConfig);
  const audio = mux.addTrack(encoder.config, { encoderDelay: encoder.encoderDelay });
  await mux.addChunk(audio, spoken[0], { timestamp: 0, key: true });
  for (let second = 0; second < 5; second += 1) {
    await mux.addChunk(track, video[0].data, { timestamp: second * 1e6, key: true });
  }
  await mux.setPadding(audio, padding);
  const { warnings } = await mux.finish();
  check(warnings.length === 2 && /samples of padding at the end are played/.test(warnings[1]), `AAC in Matroska: padding known too late is reported: ${warnings}`);
}

// --- 15. Where a copy is decoded ---
{
  const demuxer = await sublime.openDemuxer(new Blob([grouped]));
  const [picture] = demuxer.tracks;
  const index = await demuxer.index(picture.id);
  // Three runs with one delay of decoding before showing over all of
  // them, wider than the source's own.
  const delay = 5 * sample;
  for (const timescale of [index.timescale, 1000, 30_000]) {
    const mux = sublime.createMuxer("mp4");
    const track = mux.addTrack({ codec: picture.codecString, description: picture.description, codedWidth: 64, codedHeight: 64 }, { timescale });
    let at = 0;
    for (const first of [0, 12, 24]) {
      const wait = Math.round(delay * timescale / index.timescale);
      const run = await mux.copySamples(track, demuxer, picture.id, first, 12, { atTicks: at, dtsAtTicks: at - wait });
      check(Math.abs(run.dtsEndTicks - (run.endTicks - wait)) <= 1, `dtsAtTicks (${timescale}): decoded to ${run.dtsEndTicks}, shown to ${run.endTicks}`);
      at = run.endTicks;
    }
    const { blob, warnings } = await mux.finish();
    const joined = await sublime.openDemuxer(blob);
    const made = await joined.index(joined.tracks[0].id);
    const rising = made.dts.every((dts, place) => place === 0 || dts > made.dts[place - 1]);
    const close = made.dts.every((dts, place) => Math.abs((dts - made.dts[0]) / timescale - (index.dts[place] - index.dts[0]) / index.timescale) <= 1.5 / timescale);
    check(warnings.length === 0 && rising && close && Math.abs(made.ptsOffset[0] - Math.round(delay * timescale / index.timescale)) <= 1, `dtsAtTicks (${timescale}): ${made.dts} with ${made.ptsOffset}`);
    joined.close();
  }
  const mux = sublime.createMuxer("mp4");
  const track = mux.addTrack({ codec: picture.codecString, description: picture.description, codedWidth: 64, codedHeight: 64 }, { timescale: index.timescale });
  const copy = (first, times) => throws(() => mux.copySamples(track, demuxer, picture.id, first, 12, times));
  check(/after it is shown: give -?\d+ or less/.test(await copy(0, { atTicks: 0, dtsAtTicks: 0 })), "dtsAtTicks too late for B-frames is refused");
  check(/whole number/.test(await copy(0, { atTicks: 0, dtsAtTicks: 0.5 })), "dtsAtTicks between ticks is refused");
  check(await copy(0, { atTicks: 0, dtsAtTicks: -delay }) === "", "a decode time below zero is taken");
  check(/before the track's last one/.test(await copy(12, { atTicks: 12 * sample, dtsAtTicks: 0 })), "a copy decoded before what the track has is refused");
  mux.close();
  // Chunks without decode times, then a copy with one: named, not guessed.
  const mixed = sublime.createMuxer("mp4");
  const mixedTrack = mixed.addTrack(headConfig, { timescale: index.timescale, sampleEntry: "avc3" });
  await addHead(mixed, mixedTrack);
  check(/without decode times/.test(await throws(() => mixed.copySamples(mixedTrack, demuxer, picture.id, 12, 12, { atTicks: whole * sample, dtsAtTicks: 0 }))), "dtsAtTicks after chunks without dts is refused");
  mixed.close();
  demuxer.close();
}

// --- 16. onData that returns a promise ---
{
  const demuxer = await sublime.openDemuxer(new Blob([grouped]));
  const [picture] = demuxer.tracks;
  const config = { codec: picture.codecString, description: picture.description, codedWidth: 64, codedHeight: 64 };
  const wait = () => new Promise((done) => { setTimeout(done, 1); });
  const write = async (format, layout, slow, awaited) => {
    let open = 0;
    let most = 0;
    const pieces = [];
    const mux = sublime.createMuxer(format, { layout, fragmentDuration: 0.2, reserve: layout === "faststart" ? 1 << 16 : undefined, onData: (data, position) => {
      pieces.push([data, position]);
      if (!slow) {
        return undefined;
      }
      open += 1;
      most = Math.max(most, open);
      return wait().then(() => { open -= 1; });
    } });
    const track = mux.addTrack(config, { timescale: groupedIndex.timescale });
    for (const { sample: at, data } of await demuxer.read(picture.id, 0, 12)) {
      const micros = (ticks) => ticks * 1e6 / groupedIndex.timescale;
      const added = mux.addChunk(track, data, { timestamp: micros(groupedIndex.dts[at] + groupedIndex.ptsOffset[at] - groupedIndex.ptsOffset[0] - groupedIndex.dts[0]), key: at === 0 });
      if (awaited) {
        await added;
      }
    }
    await mux.copySamples(track, demuxer, picture.id, 12, 12, { atTicks: 12 * sample });
    const { size } = await mux.finish();
    check(open === 0 && most <= 1, `onData (${format}, ${layout}): ${most} pieces at once, ${open} open after finish`);
    const file = new Uint8Array(size);
    for (const [data, position] of pieces) {
      file.set(data instanceof Uint8Array ? data : new Uint8Array(await data.blob.slice(data.start, data.end).arrayBuffer()), position);
    }
    return file;
  };
  for (const [format, layout] of [["mp4", "end"], ["mp4", "faststart"], ["mp4", "fragmented"], ["mkv", undefined]]) {
    const plain = await write(format, layout, false, true);
    check(same(plain, await write(format, layout, true, true)), `onData (${format}, ${layout}): awaited, the same file`);
    check(same(plain, await write(format, layout, true, false)), `onData (${format}, ${layout}): calls not awaited keep their order`);
    // The write that fails, whichever it is, is the mux's error.
    for (const failing of [1, 2, 4]) {
      const full = new Error("the disk is full");
      let calls = 0;
      const mux = sublime.createMuxer(format, { layout, onData: async () => {
        calls += 1;
        if (calls === failing) {
          throw full;
        }
      } });
      let caught = null;
      try {
        const track = mux.addTrack(config, { timescale: groupedIndex.timescale });
        await mux.copySamples(track, demuxer, picture.id, 0, 12, { atTicks: 0 });
        await mux.copySamples(track, demuxer, picture.id, 12, 12, { atTicks: 12 * sample });
        await mux.finish();
      } catch (error) {
        caught = error;
      }
      check(caught === full || (caught === null && calls < failing), `onData (${format}, ${layout}): a failed write ${failing} of ${calls} fails the mux with its error: ${caught}`);
      check(calls <= failing || caught === null, `onData (${format}, ${layout}): nothing is written after a failed write`);
      mux.close();
    }
  }
  demuxer.close();
}

// --- 17. Options no one knows ---
{
  const refused = async (wanted, run) => {
    const said = await throws(run);
    check(wanted.test(said), `an unknown option is named: ${wanted}, said "${said}"`);
  };
  const mux = sublime.createMuxer("mp4");
  await refused(/createMuxer has no option "fastStart"/, () => sublime.createMuxer("mp4", { fastStart: true }));
  await refused(/addTrack has no option "encoder"/, () => mux.addTrack(videoConfig, { encoder: 1 }));
  await refused(/sampleEntry "avc4" is not one of/, () => mux.addTrack(videoConfig, { sampleEntry: "avc4" }));
  await refused(/sampleEntry "hev1" is not one of/, () => mux.addTrack(videoConfig, { sampleEntry: "hev1" }));
  await refused(/sampleEntry "avc3" is not one of vp09/, () => mux.addTrack({ codec: "vp09.00.10.08", codedWidth: 64, codedHeight: 64 }, { sampleEntry: "avc3" }));
  const track = mux.addTrack(videoConfig, { "sample-entry": "avc1", name: "Picture", language: undefined, whatever: undefined });
  await refused(/addDescription has no option "sampleEntry"/, () => mux.addDescription(track, videoConfig, { sampleEntry: "avc3" }));
  await refused(/copySamples has no option "at"/, () => mux.copySamples(track, null, 1, 0, 1, { at: 0 }));
  await refused(/addChunk has no option "pts"/, () => mux.addChunk(track, video[0].data, { pts: 0, key: true }));
  // An avc3 codec string is not written as avc1 without a word (1.7.0).
  for (const [extra, entry] of [[{}, "avc3"], [{ sampleEntry: "avc3" }, "avc3"], [{ sampleEntry: "avc1" }, "avc1"]]) {
    const named = sublime.createMuxer("mp4");
    named.addTrack({ ...videoConfig, codec: videoConfig.codec.replace("avc1", "avc3") }, extra);
    await named.addChunk(0, video[0].data, { timestamp: 0, key: true });
    const { bytes } = await named.finish();
    const other = entry === "avc3" ? "avc1" : "avc3";
    check(Buffer.from(box(bytes, "stsd")).includes(entry) && !Buffer.from(box(bytes, "stsd")).includes(other), `an avc3 codec string with ${JSON.stringify(extra)} is written as ${entry}`);
  }
  // What README documents, and what WebCodecs hands over, all at once.
  await mux.addChunk(track, video[0].data, { timestamp: 0, dts: 0, duration: 1, type: "key", key: true, description: 0, decoderConfig: videoConfig, svc: {}, alphaSideData: undefined });
  check((await mux.finish()).warnings.length === 0, "refused options leave the muxer usable");
  const all = sublime.createMuxer("mp4", {
    layout: "faststart", faststart: true, fragmented: false, reserve: 4096, expectedDuration: 1, fragmentDuration: 1, tags: {}, onData: () => {},
    video: true, audio: false, tracks: [], chapters: [], cover: undefined,
  });
  all.close();
}

// --- 18. One description of two encoders' parameter sets ---
{
  const { renumberPps, parameterSets, lengthPrefixedToAnnexB } = sublime.bitstream;
  const demuxer = await sublime.openDemuxer(new Blob([grouped]));
  const [picture] = demuxer.tracks;
  const join = sublime.joinDescriptions(picture.description, headConfig);
  check(join.ppsIds instanceof Map && join.ppsIds.get(0) === 15 && join.lengthSize === 4 && join.encoderLengthSize === 4, `joinDescriptions: ids ${JSON.stringify([...join.ppsIds])}`);
  const { units } = parameterSets("avc1", join.description);
  check(units.length === 4 && same(units[0], own[0]) && same(units[2], own[1]), "joinDescriptions: the source's sets are as they were");
  const spoken = await sublime.parseVideoConfig("avc1.640028", join.description);
  check(spoken.width === 64 && spoken.entropy === "cabac", `joinDescriptions: the record reads: ${JSON.stringify(spoken)}`);
  const again = sublime.joinDescriptions(join.description, headConfig);
  check(same(again.description, join.description) && again.ppsIds.get(0) === 15, "joinDescriptions: sets that are there are not put in twice");
  for (const [format, layout] of [["mp4", "end"], ["mp4", "fragmented"], ["mkv", undefined]]) {
    const name = `joined avc1 (${format}, ${layout ?? "clusters"})`;
    const written = sink();
    const pieces = [];
    const mux = sublime.createMuxer(format, { layout, onData: (data, position) => { pieces.push([data, position]); } });
    const track = mux.addTrack({ ...headConfig, codec: picture.codecString, description: join.description }, { timescale: groupedIndex.timescale });
    for (const { sample: at, data } of headPackets) {
      const frame = (headIndex.dts[at] + headIndex.ptsOffset[at] - headIndex.startTicks) / headIndex.duration[0];
      await mux.addChunk(track, renumberPps(data, join.ppsIds), { timestamp: Math.round(frame * 1e6 / 12), duration: Math.round(1e6 / 12), key: (headIndex.flags[at] & 1) === 1 });
    }
    await mux.copySamples(track, demuxer, picture.id, 12, 24, { atTicks: whole * sample });
    const { warnings } = await mux.finish();
    for (const [data, position] of pieces) {
      written.onData(data instanceof Uint8Array ? data : new Uint8Array(await data.blob.slice(data.start, data.end).arrayBuffer()), position);
    }
    const file = written.file();
    check(warnings.length === 0, `${name}: one description, no warning: ${warnings}`);
    const probed = ffprobe(`joined-${layout ?? "clusters"}.${format}`, file);
    check(!probed || probed.errors === "", `${name}: ffmpeg: ${JSON.stringify(probed)}`);
    const joined = await sublime.openDemuxer(new Blob([file]));
    const [out] = joined.tracks;
    const got = await joined.read(out.id, 0, whole + 24);
    const from = await demuxer.read(picture.id, 12, 24);
    check(same(out.description, join.description) && from.every(({ data }, at) => same(data, got[whole + at].data)), `${name}: the copied samples are untouched`);
    joined.close();
    if (probed) {
      const sums = (path) => spawnSync("ffmpeg", ["-v", "error", "-i", path, "-map", "0:v", "-fps_mode", "passthrough", "-f", "framemd5", "-"]).stdout.toString().split("\n").filter((row) => row && !row.startsWith("#")).map((row) => row.split(",")[5].trim());
      writeFileSync(`${scratch}/grouped.mp4`, grouped);
      const wanted = [...sums("tests/fixtures/demux/h264-edge.mp4"), ...sums(`${scratch}/grouped.mp4`).slice(12, 36)];
      check(sums(`${scratch}/joined-${layout ?? "clusters"}.${format}`).join() === wanted.join(), `${name}: every picture decodes as in its own stream`);
    }
  }
  demuxer.close();

  // Emulation prevention, by hand: a slice of pictures set 0 whose data
  // has escapes, starts one in the header's last byte, and ends in
  // CABAC's zero words. first_mb 0, type 7 (I), id: 1 0001000 1 ....
  const prefixed = (...bytes) => Uint8Array.of(0, 0, 0, bytes.length, ...bytes);
  const slice = [0x65, 0x88, 0x80, 0, 0, 3, 1, 0x40, 0, 0, 3, 0, 0, 3];
  const moved = renumberPps(prefixed(...slice), join.ppsIds);
  // The id's bit 1 becomes 000010000: a byte more, all after it in step.
  check(same(moved, prefixed(0x65, 0x88, 0x08, 0, 0, 3, 0, 1, 0x40, 0, 0, 3, 0, 0, 3)), `renumberPps: ${Buffer.from(moved).toString("hex")}`);
  check(same(renumberPps(moved, new Map([[15, 0]])), prefixed(...slice)), "renumberPps: and back");
  check(same(renumberPps(prefixed(...slice), { 0: 0 }, { to: 2 }), [0, slice.length, ...slice]), "renumberPps: lengths of another size");
  check(same(renumberPps(new Uint8Array([...prefixed(0x67, 1, 2, 3), ...prefixed(6, 0, 1, 0x80, 0x80), ...prefixed(6, 5, 1, 7, 0x80), ...prefixed(...slice)]), { 0: 0 }), new Uint8Array([...prefixed(6, 5, 1, 7, 0x80), ...prefixed(...slice)])), "renumberPps: sets and buffering periods are left out");
  const refusals = [
    [/refers to picture parameter set 0/, () => renumberPps(prefixed(...slice), new Map([[1, 2]]))],
    [/within its bytes/, () => renumberPps(prefixed(...slice), new Map([[0, 1]]))],
    [/scalable or multiview/, () => renumberPps(prefixed(0x74, 1, 2, 3), join.ppsIds)],
    [/Annex B/, () => renumberPps(lengthPrefixedToAnnexB(prefixed(...slice)), join.ppsIds)],
    [/the encoder is hevc/, () => sublime.joinDescriptions(picture, { codec: "hvc1.1.6.L93.B0", description: picture.description })],
    [/profile is 100 and the encoder's 66/, () => sublime.joinDescriptions(picture.description, headConfig.description.map((byte, at) => (at === 1 ? 66 : byte)))],
  ];
  for (const [wanted, run] of refusals) {
    const said = await throws(run);
    check(wanted.test(said), `joining refuses: ${wanted}, said "${said}"`);
  }
  // Streams joined until an id gives out: 0 goes to 15 to 30, then to
  // none below 57. Each differs in its sequence set's reserved bits.
  let { description } = picture;
  let count = 0;
  const { units: plain } = parameterSets("avc1", headConfig.description);
  const said = await throws(() => {
    for (; count < 40; count += 1) {
      const other = plain[1];
      const sequence = plain[0].slice();
      sequence[2] = count;                      // the constraint flags' reserved bits
      const record = new Uint8Array([1, 100, 0, headConfig.description[3], 0xFF, 0xE1, 0, sequence.length, ...sequence, 1, 0, other.length, ...other]);
      ({ description } = sublime.joinDescriptions(description, record));
    }
  });
  check(count === 16 && /no free picture parameter set id below 57/.test(said), `joining refuses past the ids: after ${count}, "${said}"`);
  for (let end = 0; end < join.description.length; end += 1) {
    await throws(() => sublime.joinDescriptions(join.description.slice(0, end), headConfig));
  }
}

if (threaded) {
  sublime.close();
}
rmSync(scratch, { recursive: true, force: true });
if (failures.length > 0) {
  console.error(failures.join("\n"));
  process.exit(1);
}
console.log(`muxer (${threaded ? "threaded loader" : "plain loader"}${hasProbe ? ", ffprobe" : ""}): ok`);
