// Writes bundles.json, the list of every module in the release with what
// each converts, so that a page can pick the smallest that covers its
// formats (wasm/README.md, Bundles), whether it decodes audio, and what
// `encodeAudio` writes. Run by scripts/check-bundles.sh:
//   node wasm/manifest.mjs <bundles.json> <path>:<file>:<families>:<variant> ...
// <families> is comma separated, or `all` for the full modules; <variant>
// is small, fast, or threads.
import { readFileSync, writeFileSync } from "node:fs";
import { brotliCompressSync, constants } from "node:zlib";
import { Sublime } from "./sublime.js";
import { FAMILIES } from "./families.mjs";

const [outPath, ...entries] = process.argv.slice(2);
const version = /^version = "([^"]+)"/m.exec(readFileSync(new URL("./Cargo.toml", import.meta.url), "utf8"))[1];
const brotli = (bytes) => brotliCompressSync(bytes, {
  params: { [constants.BROTLI_PARAM_QUALITY]: 11, [constants.BROTLI_PARAM_SIZE_HINT]: bytes.length },
}).length;

// The formats a set of families converts, read from its small or fast
// build (a threaded build lists what they do), and the audio formats its
// `encodeAudio` writes, found by writing a moment of silence as each.
const formatsOf = new Map();
const encodesOf = new Map();
const parsed = entries.map((entry) => {
  const [path, file, families, variant] = entry.split(":");
  return { path, file, families, variant };
});
for (const { path, families, variant } of parsed) {
  if (variant !== "threads" && !formatsOf.has(families)) {
    const module = await Sublime.load(readFileSync(path));
    const formats = module.formats();
    formatsOf.set(families, formats.map((format) => format.id));
    const silence = new Float32Array(2048);
    const encodes = formats
      .filter((format) => format.category === "audio")
      .map((format) => format.id)
      .filter((id) => module.encodeAudio(silence, { sampleRate: 44100, channels: 2 }, id).status.startsWith("converted"));
    encodesOf.set(families, encodes);
  }
}
const bundles = parsed.map(({ path, file, families, variant }) => {
  const bytes = readFileSync(path);
  const named = families === "all" ? Object.keys(FAMILIES) : families.split(",");
  if (named.includes("heic") && !named.includes("images")) named.push("images");
  return {
    file,
    families: named,
    variant,
    loader: variant === "threads" ? "sublime-threads.js" : "sublime.js",
    formats: formatsOf.get(families),
    // Whether `decodeAudio` and `probeAudio` are to be had (the audio
    // family; the loaders then import `sublime-decode.js`).
    decodeAudio: WebAssembly.Module.exports(new WebAssembly.Module(bytes)).some((entry) => entry.name === "decode_open"),
    // The audio formats `encodeAudio` writes (`m4a` and `aac` for AAC).
    encodeAudio: encodesOf.get(families),
    bytes: bytes.length,
    brotli: brotli(bytes),
  };
});
writeFileSync(outPath, JSON.stringify({ version, bundles }, null, 2) + "\n");
console.log(`${outPath}: ${bundles.length} modules`);
