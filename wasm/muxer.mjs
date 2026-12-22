// The push muxer as a video editor's export uses it, and the streaming AAC
// encoder beside it, through the module under node. Run from the
// repository root after scripts/check-wasm.sh has built the modules:
//   node wasm/muxer.mjs <sublime.wasm>            (the plain loader)
//   node wasm/muxer.mjs <sublime-threads.wasm> threads
// Each part names what it holds the muxer to: in a worker, the bytes it
// keeps, fast start going back once, the order chunks are written in,
// timescales and decode times, priming and padding, colour and shape,
// WebM's index, and createAudioEncoder against encodeAudio. Where ffprobe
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
    const shown = Math.round(frames * 1000 / sampleRate);
    check(elst && u32(elst, 4) === 1 && i32(elst, 12) === 1024 && Math.abs(u32(elst, 8) - shown) <= 1, `${format}: the priming and padding are cut: ${elst && Buffer.from(elst).toString("hex")}`);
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
    check(finished.warnings.length === 0, `${what}: ${finished.warnings}`);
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
      // with the picture (Matroska does not cut AAC's delay, and tracks
      // waited for are given none: there the first packet is at zero).
      check(Math.abs(Number(audioStream.start_time)) < 0.001, `${what}: the sound starts with the picture: ${audioStream.start_time}`);
      const [shown, heard] = probePackets(name, file);
      const delay = format === "mkv" || waited ? 0 : 1024 / 22050;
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

if (threaded) {
  sublime.close();
}
rmSync(scratch, { recursive: true, force: true });
if (failures.length > 0) {
  console.error(failures.join("\n"));
  process.exit(1);
}
console.log(`muxer (${threaded ? "threaded loader" : "plain loader"}${hasProbe ? ", ffprobe" : ""}): ok`);
