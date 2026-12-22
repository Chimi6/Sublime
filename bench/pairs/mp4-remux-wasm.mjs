// The module's side of the mp4-remux pair, by hand under node:
//   node bench/pairs/mp4-remux-wasm.mjs <sublime.wasm> <clip.mov> <out-directory>
// Three measurements, each printed as a line:
//
// 1. Planning a copy of a file that stays on disk (`remux`): the time, how
//    many reads it took and how many bytes they were, and the plan's size.
// 2. Carrying the plan out through `writeTo` into a file: the wall time
//    (node reading and writing 4 MiB at a time; a browser's Blob does this
//    part itself).
// 3. The push muxer fed two hours of chunks (216,000 of video at 30 a
//    second, 337,500 of audio) through `onData` into nothing: the time a
//    chunk, the index's size, and the module's memory at the end. The
//    chunks' bytes are zeros of a real size; the muxer does not look at them.
//
// The process's peak memory is printed last (the whole of node with it).
import { closeSync, openSync, readFileSync, readSync, statSync, writeSync } from "node:fs";
import { Sublime } from "../../wasm/sublime.js";

const [modulePath, inputPath, outDirectory] = process.argv.slice(2);
const sublime = await Sublime.load(readFileSync(modulePath));
const megabytes = (bytes) => (bytes / 1048576).toFixed(1);

const input = openSync(inputPath, "r");
const source = {
  size: statSync(inputPath).size,
  reads: 0,
  readBytes: 0,
  read(offset, length) {
    const bytes = new Uint8Array(length);
    let done = 0;
    while (done < length) {
      const got = readSync(input, bytes, done, length - done, offset + done);
      if (got === 0) break;
      done += got;
    }
    source.reads += 1;
    source.readBytes += length;
    return bytes;
  },
};

for (const [to, options] of [["mp4", {}], ["m4a", {}], ["mp4", { start: 60, end: 120, "strip-metadata": true }]]) {
  source.reads = 0;
  source.readBytes = 0;
  const started = performance.now();
  const plan = await sublime.remux(source, "mov", to, options);
  const planned = performance.now() - started;
  const ranges = plan.pieces.filter((piece) => !(piece instanceof Uint8Array)).length;
  const made = plan.pieces.filter((piece) => piece instanceof Uint8Array).reduce((sum, piece) => sum + piece.length, 0);
  console.log(`plan mov -> ${to} ${JSON.stringify(options)}: ${plan.status} in ${planned.toFixed(1)} ms; read ${source.readBytes} bytes of ${megabytes(source.size)} MB in ${source.reads} reads; the new file is ${megabytes(plan.size)} MB: ${made} bytes written by the module and ${ranges} ranges of the source`);
  if (to === "mp4" && Object.keys(options).length === 0) {
    const output = openSync(`${outDirectory}/out-wasm.mp4`, "w");
    const writing = performance.now();
    await plan.writeTo((bytes, position) => writeSync(output, bytes, 0, bytes.length, position));
    closeSync(output);
    const seconds = (performance.now() - writing) / 1000;
    console.log(`writeTo: ${megabytes(plan.size)} MB in ${seconds.toFixed(2)} s (${(plan.size / 1048576 / seconds).toFixed(0)} MB/s through node's file calls)`);
  }
}
closeSync(input);

// The muxer: two hours, the chunks interleaved as two encoders would emit them.
const avcC = new Uint8Array([1, 100, 0, 40, 255, 225, 0, 4, 103, 100, 0, 40, 1, 0, 4, 104, 238, 60, 128]);
for (const layout of ["end", "faststart", "fragmented"]) {
  const before = sublime.exports.memory.buffer.byteLength;
  let written = 0;
  let calls = 0;
  const mux = sublime.createMuxer("mp4", {
    layout,
    expectedDuration: 7200,
    onData: (bytes) => { written += bytes.length; calls += 1; },
    tracks: [
      { codec: "avc1.640028", codedWidth: 1920, codedHeight: 1080, description: avcC },
      { codec: "mp4a.40.2", sampleRate: 48000, numberOfChannels: 2 },
    ],
  });
  const videoChunk = new Uint8Array(24000);
  const keyChunk = new Uint8Array(120000);
  const audioChunk = new Uint8Array(340);
  const frames = 7200 * 30;
  let audioTime = 0;
  let chunks = 0;
  const started = performance.now();
  for (let frame = 0; frame < frames; frame += 1) {
    const timestamp = Math.round(frame * 1e6 / 30);
    const key = frame % 60 === 0;
    mux.addChunk(0, key ? keyChunk : videoChunk, { timestamp, type: key ? "key" : "delta" });
    chunks += 1;
    while (audioTime <= timestamp) {
      mux.addChunk(1, audioChunk, { timestamp: audioTime, type: "key" });
      audioTime += Math.round(1024e6 / 48000);
      chunks += 1;
    }
  }
  const finished = mux.finish();
  const seconds = (performance.now() - started) / 1000;
  const grown = sublime.exports.memory.buffer.byteLength - before;
  console.log(`muxer (${layout}): ${chunks} chunks, ${megabytes(written)} MB in ${seconds.toFixed(2)} s (${(seconds * 1e6 / chunks).toFixed(2)} us a chunk, ${(written / 1048576 / seconds).toFixed(0)} MB/s through onData, ${calls} calls); the module's memory grew by ${megabytes(grown)} MB; warnings: ${JSON.stringify(finished.warnings)}`);
}
console.log(`peak memory of the node process: ${megabytes(process.resourceUsage().maxRSS * 1024)} MB`);
