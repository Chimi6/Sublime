// Writes bundles.json, the list of every module in the release with what
// each converts, so that a page can pick the smallest that covers its
// formats (wasm/README.md, Bundles), whether it decodes audio, what
// `encodeAudio` writes and `createAudioEncoder` makes, and the scripts to ship beside it. Run by
// scripts/check-bundles.sh:
//   node wasm/manifest.mjs <bundles.json> <path>:<file>:<families>:<variant> ...
// <families> is comma separated, or `all` for the full modules; <variant>
// is small, fast, or threads.
import { readFileSync, writeFileSync } from "node:fs";
import { brotliCompressSync, constants } from "node:zlib";
import { Sublime } from "./sublime.js";
import { fallbackNames } from "./sublime-threads.js";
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
  if (["heic", "svg", "animation", "pdf-render"].some((family) => named.includes(family)) && !named.includes("images")) named.push("images");
  if (named.includes("pdf-render") && !named.includes("pdf")) named.push("pdf");
  const exported = WebAssembly.Module.exports(new WebAssembly.Module(bytes)).map((entry) => entry.name);
  const threads = variant === "threads";
  // Whether `decodeAudio` and `probeAudio` are to be had (the audio
  // family; the loaders then import `sublime-decode.js`), and the media
  // calls (the media family; `sublime-media.js`).
  const decodeAudio = exported.includes("decode_open");
  const media = exported.includes("mux_open");
  // `openTracer` (the svg family; `sublime-trace.js`).
  const tracing = exported.includes("trace_open");
  // Whether `openPdf` draws a PDF's pages (the pdf-render family).
  const pages = exported.includes("pdf_open");
  // What `createAudioEncoder` takes (the audio or the media family).
  const audioEncoders = exported.includes("aac_open") ? ["aac"] : [];
  // Whether animations are read and written by frames (the animation family;
  // `sublime-animation.js`).
  const animation = exported.includes("anim_open");
  const loader = threads ? "sublime-threads.js" : "sublime.js";
  return {
    file,
    families: named,
    variant,
    loader,
    // Every script the loader imports or starts for this module, the
    // loader first: what to ship beside it (wasm/bundle.mjs holds the
    // list to the loaders' own imports).
    files: [
      loader,
      ...(threads ? ["sublime-threads-worker.js"] : []),
      ...(media ? ["sublime-media.js"] : []),
      ...(tracing ? ["sublime-trace.js"] : []),
      ...(decodeAudio || audioEncoders.length ? ["sublime-decode.js"] : []),
      ...(animation ? ["sublime-animation.js"] : []),
      ...(pages ? ["sublime-pdf.js"] : []),
    ],
    // The modules a threaded one falls back to on a page that is not
    // cross-origin isolated, from beside it (`fallbackNames`).
    ...(threads ? { fallback: fallbackNames(file) } : {}),
    formats: formatsOf.get(families),
    decodeAudio,
    media,
    tracing,
    animation,
    // The audio formats `encodeAudio` writes (`m4a` and `aac` for AAC).
    encodeAudio: encodesOf.get(families),
    // The codecs `createAudioEncoder` makes packets of.
    audioEncoders,
    pages,
    bytes: bytes.length,
    brotli: brotli(bytes),
  };
});
writeFileSync(outPath, JSON.stringify({ version, bundles }, null, 2) + "\n");
console.log(`${outPath}: ${bundles.length} modules`);
