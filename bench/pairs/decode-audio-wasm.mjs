// One decode of a file by the module under node, for
// DOCS/benchmarks/decode-audio-wasm.md (run by decode-audio-wasm.sh):
//
//   node bench/pairs/decode-audio-wasm.mjs <module.wasm> <file> [start end]
//
// `decodeAudio` reads the file behind `{ size, read }` (node's `readSync`
// into one reused buffer, as a `Blob` is read in a page) and hands each
// chunk to a callback that looks at one sample of it and lets it go.
// Prints JSON: the description, the time to the first chunk and in all,
// frames and chunks, bytes of the file read and the most the module held
// at once, and the module's memory before and after.
import { closeSync, fstatSync, openSync, readFileSync, readSync } from "node:fs";
import { Sublime } from "../../wasm/sublime.js";

const [modulePath, path, start, end] = process.argv.slice(2);
const sublime = await Sublime.load(readFileSync(modulePath));
const descriptor = openSync(path, "r");
let buffer = new Uint8Array(0);
let reads = 0;
const source = {
  size: fstatSync(descriptor).size,
  read(offset, length) {
    if (buffer.length < length) buffer = new Uint8Array(length);
    reads += 1;
    const got = readSync(descriptor, buffer, 0, length, offset);
    return buffer.subarray(0, got);
  },
};
const memoryBefore = sublime.exports.memory.buffer.byteLength;
const began = performance.now();
const info = await sublime.probeAudio(source);
const probed = performance.now();
let first = null;
let frames = 0;
let chunks = 0;
let peak = 0;
const options = { chunkFrames: 65536 };
if (start !== undefined) options.start = Number(start);
if (end !== undefined) options.end = Number(end);
const summary = await sublime.decodeAudio(source, {
  ...options,
  onChunk(chunk) {
    if (first === null) first = performance.now();
    chunks += 1;
    frames += chunk.channels[0].length;
    peak = Math.max(peak, Math.abs(chunk.channels[0][chunk.channels[0].length >> 1]));
  },
});
const ended = performance.now();
closeSync(descriptor);
const seconds = frames / info.sampleRate;
console.log(JSON.stringify({
  file: path,
  bytes: source.size,
  codec: info.codec,
  sampleRate: info.sampleRate,
  channels: info.channels,
  duration: info.duration,
  estimated: info.estimated,
  probeMs: Math.round((probed - began) * 10) / 10,
  firstChunkMs: Math.round((first - probed) * 10) / 10,
  decodeSeconds: Math.round((ended - probed)) / 1000,
  realtime: Math.round(seconds / ((ended - probed) / 1000)),
  frames,
  chunks,
  reads,
  read: summary.read,
  held: summary.held,
  moduleBefore: memoryBefore,
  moduleAfter: sublime.exports.memory.buffer.byteLength,
  peak,
}));
