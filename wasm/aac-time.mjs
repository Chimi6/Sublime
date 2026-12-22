// Times wav -> m4a (AAC) in the three modules under node, at the default
// quality and at 128 kbps, and `encodeAudio` from samples in hand. Run by
// hand from the repository root after scripts/check-wasm.sh has built
// them (the numbers are in DOCS/benchmarks/wav-aac.md):
//   node wasm/aac-time.mjs <input.wav> <sublime.wasm> <sublime-fast.wasm> <sublime-threads.wasm>
import { readFileSync } from "node:fs";
import { Sublime } from "./sublime.js";
import { SublimeThreads } from "./sublime-threads.js";

const [wavPath, smallPath, fastPath, threadedPath] = process.argv.slice(2);
const wav = new Uint8Array(readFileSync(wavPath));
// The least of three runs, and the last result.
const best = async (run) => {
  let least = Infinity;
  let result;
  for (let round = 0; round < 3; round += 1) {
    const start = performance.now();
    result = await run();
    least = Math.min(least, performance.now() - start);
  }
  return [least, result];
};
// The WAV's samples as 16-bit frames, for encodeAudio: a plain
// 44-byte header is assumed (the corpus's are).
const channels = wav[22];
const sampleRate = wav[24] | (wav[25] << 8) | (wav[26] << 16) | (wav[27] << 24);
const frames = new Int16Array(wav.buffer.slice(44, 44 + ((wav.length - 44) & ~1)));
const outputs = [];
const modules = [
  ["sublime.wasm", () => Sublime.load(readFileSync(smallPath))],
  ["sublime-fast.wasm", () => Sublime.load(readFileSync(fastPath))],
  ["sublime-threads.wasm (8 threads)", () => SublimeThreads.load(new Uint8Array(readFileSync(threadedPath)), { threads: 8 })],
];
for (const [name, load] of modules) {
  const sublime = await load();
  const [quality, byQuality] = await best(() => sublime.convert(wav, "wav", "m4a", { quality: 80 }));
  const [constant, byRate] = await best(() => sublime.convert(wav, "wav", "m4a", { bitrate: 128 }));
  const [samples, bySamples] = await best(() => sublime.encodeAudio(frames, { sampleRate, channels }, "m4a", { quality: 80 }));
  outputs.push([byQuality.bytes, byRate.bytes, bySamples.bytes]);
  console.log(`${name}: wav -> m4a at quality 80 ${quality.toFixed(0)} ms (${byQuality.bytes.length} bytes), at 128 kbps ${constant.toFixed(0)} ms (${byRate.bytes.length} bytes); encodeAudio at quality 80 ${samples.toFixed(0)} ms`);
  sublime.close?.();
}
const same = (one, other) => one.length === other.length && one.every((byte, index) => byte === other[index]);
const agree = outputs.every((each) => each.every((bytes, index) => same(bytes, outputs[0][index])));
console.log(agree ? "the same bytes from each" : "THE BYTES DIFFER");
