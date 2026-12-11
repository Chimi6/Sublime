// Times wav -> mp3 and mp3 -> wav in the three modules under node. Run by
// hand from the repository root after scripts/check-wasm.sh has built
// them (the numbers are in DOCS/benchmarks/wav-mp3.md):
//   node wasm/mp3-time.mjs <input.wav> <sublime.wasm> <sublime-fast.wasm> <sublime-threads.wasm>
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
const sizes = [];
const modules = [
  ["sublime.wasm", () => Sublime.load(readFileSync(smallPath))],
  ["sublime-fast.wasm", () => Sublime.load(readFileSync(fastPath))],
  ["sublime-threads.wasm (8 threads)", () => SublimeThreads.load(new Uint8Array(readFileSync(threadedPath)), { threads: 8 })],
];
for (const [name, load] of modules) {
  const sublime = await load();
  const [encode, mp3] = await best(() => sublime.convert(wav, "wav", "mp3", { quality: 80 }));
  const [decode] = await best(() => sublime.convert(mp3.bytes, "mp3", "wav"));
  sizes.push(mp3.bytes.length);
  console.log(`${name}: wav -> mp3 ${encode.toFixed(0)} ms, mp3 -> wav ${decode.toFixed(0)} ms, ${mp3.bytes.length} bytes`);
  sublime.close?.();
}
console.log(sizes.every((size) => size === sizes[0]) ? "the same size from each" : "THE SIZES DIFFER");
