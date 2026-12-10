// The threaded module and its loader under node, which has shared memory
// and workers as a cross-origin isolated page does: what smoke.mjs and
// hostile.mjs prove of the other two modules, through the asynchronous API,
// and what only this one has (a pool, a crash on a thread, the fallback).
// Run from the repository root after scripts/check-wasm.sh has built the
// three modules:
//   node wasm/threads.mjs <sublime-threads.wasm> <sublime-fast.wasm> <sublime.wasm>
import { readFileSync } from "node:fs";
import { SublimeThreads } from "./sublime-threads.js";

const [threadedPath, fastPath, smallPath] = process.argv.slice(2);
const failures = [];
const check = (condition, what) => { if (!condition) failures.push(what); };
const read = (path) => new Uint8Array(readFileSync(path));
const utf8 = (bytes) => new TextDecoder().decode(bytes);

const sublime = await SublimeThreads.load(read(threadedPath), { threads: 4 });
check(sublime.threaded && sublime.threads === 4 && sublime.workers === 11, `four threads on eleven workers: ${sublime.threads} on ${sublime.workers}`);

// --- What smoke.mjs checks, through promises ---
const formats = await sublime.formats();
check(formats.some(format => format.id === "pages") && formats.every(format => Array.isArray(format.read_options) && Array.isArray(format.write_options)), "formats lists pages, with options");
check((await sublime.paths()).some(path => path.from === "pages" && path.to === "docx"), "paths lists pages -> docx");
check(await sublime.formatFor("Photo.HEIC") === "heic" && await sublime.formatFor("x.nope") === null, "formatFor reads the extension");

const pages = read("tests/fixtures/pages/text-styles.pages");
const docx = await sublime.convert(pages, "pages", "docx");
check(docx.status === "converted" && docx.losses.length === 0 && docx.message.includes("carry over") && docx.bytes[0] === 0x50 && docx.bytes[1] === 0x4b && docx.bytes.length > 2000, `pages -> docx: ${docx.status} ${docx.message}`);
check(!(docx.bytes.buffer instanceof SharedArrayBuffer), "the result is the caller's own bytes, not the shared memory");
check(utf8((await sublime.convert(pages, "pages", "markdown")).bytes).startsWith("# Text Styles"), "pages -> markdown starts with the title");
const events = await sublime.convert(pages, "pages", "markdown-json");
check(events.status.startsWith("converted") && events.bytes.length > 100, `pages -> markdown-json (two hops): ${events.status} ${events.message}`);

// Images: the readers and writers that start threads here.
const heic = read("tests/fixtures/heic/apple-photo.heic");
const png = await sublime.convert(heic, "heic", "png");
check(png.status.startsWith("converted") && png.bytes[1] === 0x50 && png.bytes.length > 100000, `heic -> png: ${png.status} ${png.message}`);
const jpeg = await sublime.convert(heic, "heic", "jpeg");
check(jpeg.status.startsWith("converted") && jpeg.bytes[0] === 0xff && jpeg.bytes[1] === 0xd8, `heic -> jpeg: ${jpeg.status} ${jpeg.message}`);
const again = await sublime.convert(png.bytes, "png", "heic", { quality: 60, effort: "fast" });
check(again.status.startsWith("converted") && utf8(again.bytes.slice(4, 12)) === "ftypheic", `png -> heic: ${again.status} ${again.message}`);
const back = await sublime.convert(again.bytes, "heic", "png");
check(back.status.startsWith("converted") && back.bytes[1] === 0x50, `heic -> png of our own file: ${back.status} ${back.message}`);
check(await sublime.peakThreads() > 1, `the conversions ran on threads: ${await sublime.peakThreads()} at once`);

// The status is this file's: 8-bit PPM to PNG may lose something of other
// files and loses nothing of this one, as the command line's exit 0 says.
const tiny = new Uint8Array(15 + 64 * 48 * 3).map((_, index) => (index * 37) & 255);
tiny.set(new TextEncoder().encode("P6\n64 48\n255\n"));
const tinyPng = await sublime.convert(tiny, "ppm", "png");
check(tinyPng.status === "converted" && tinyPng.losses.length === 0, `8-bit ppm -> png loses nothing: ${tinyPng.status} ${tinyPng.message}`);
check((await sublime.convert(tiny, "ppm", "jpeg")).status === "converted-with-loss", "ppm -> jpeg is with loss for every file");

// Options, statuses, parts.
const csv = new TextEncoder().encode("a,b\n1,2\n");
const json = await sublime.convert(csv, "csv", "json");
check(json.status === "converted" && utf8(json.bytes).includes("\"a\"") && json.warnings.length === 0 && json.crashed === false, `csv -> json: ${json.status} ${json.message}`);
const unused = await sublime.convert(csv, "csv", "json", { quality: 50 });
check(unused.status === "converted" && unused.warnings.length === 1 && unused.warnings[0].includes("quality"), `unused option warns: ${unused.warnings}`);
const bad = await sublime.convert(csv, "csv", "json", { effort: "turbo" });
check(bad.status === "failed" && bad.message.includes("effort") && bad.bytes.length === 0, `bad effort fails: ${bad.message}`);
check((await sublime.convert(csv, "csv", "nope")).status === "unknown-format", "unknown format id");
const tables = new TextEncoder().encode("# A\n\n| x |\n|---|\n| 1 |\n\n# B\n\n| y |\n|---|\n| 2 |\n");
const split = await sublime.convert(tables, "markdown", "csv");
check(split.parts === 2 && split.bytes[0] === 0x50 && utf8(split.bytes).includes("A.csv"), `markdown -> csv with two tables is a ZIP: ${split.status} ${split.message}`);

// Calls made together run one after another, each with its own answer.
const together = await Promise.all([
  sublime.convert(csv, "csv", "json"),
  sublime.convert(new TextEncoder().encode("c\n3\n"), "csv", "json"),
  sublime.formats(),
  sublime.convert(heic, "heic", "jpeg"),
]);
check(utf8(together[0].bytes) === utf8(json.bytes) && utf8(together[1].bytes).includes("\"c\"") && together[2].length === formats.length && together[3].bytes.length === jpeg.bytes.length, "calls made together keep their own results");

// Fonts.
const mixed = new TextEncoder().encode("# Héllo Привет 日本語\n");
const textOf = async (pdf) => utf8((await sublime.convert(pdf, "pdf", "text")).bytes).trim();
check((await sublime.fonts()).length === 0, "no fonts to begin with");
const bare = await sublime.convert(mixed, "markdown", "pdf");
check(bare.status === "converted-with-loss" && await textOf(bare.bytes) === "Héllo ?????? ???" && bare.losses.length === 1 && bare.uncovered.characters === 9, `markdown -> pdf without fonts: ${bare.status} ${JSON.stringify(bare.losses)}`);
check((await sublime.uncovered("# Héllo Привет 日本語\n")).characters === 9 && (await sublime.uncovered("Plain café")).characters === 0, "uncovered counts what no font covers");
const droid = read("tests/fixtures/fonts/DroidSans.ttf");
const added = await sublime.addFont(droid);
check(added.family === "Droid Sans" && added.outlines === "truetype" && added.bytes === droid.length, `addFont describes the font: ${JSON.stringify(added)}`);
check((await sublime.addFont(read("tests/fixtures/fonts/NotoSansCJKjp-Subset.otf"))).outlines === "cff", "a CID-keyed CFF font is accepted");
const full = await sublime.convert(mixed, "markdown", "pdf");
check(await textOf(full.bytes) === "Héllo Привет 日本語" && full.losses.length === 0 && full.uncovered === null, `markdown -> pdf with fonts: ${JSON.stringify(full.losses)}`);
const refused = await sublime.addFont(new TextEncoder().encode("not a font at all")).then(() => "", (error) => error.message);
check(refused.includes("not a TrueType or OpenType font") && (await sublime.fonts()).length === 2, `junk is refused and not held: ${refused}`);
await sublime.clearFonts();
check((await sublime.fonts()).length === 0, "clearFonts drops them");

// --- What hostile.mjs checks: every hostile input ends cleanly ---
const hostile = async (name, bytes, to, expect) => {
  const result = await sublime.convert(bytes, await sublime.formatFor(name), await sublime.formatFor(`x.${to}`));
  const ended = result.status.startsWith("converted") ? "ok" : "error";
  if (result.crashed) {
    failures.push(`${name} -> ${to}: ${result.message}`);
  } else if (ended !== expect) {
    failures.push(`${name} -> ${to}: ${ended} (${result.message}), expected ${expect}`);
  }
};
const directory = "tests/fixtures/hostile";
for (const line of readFileSync(`${directory}/cases.txt`, "utf8").split("\n")) {
  if (!line.trim() || line.startsWith("#")) continue;
  const [name, to, expect] = line.trim().split(/\s+/);
  await hostile(name, read(`${directory}/${name}`), to, expect);
}
const DEEP = 20000;
const deep = (open, middle, close) => open.repeat(DEEP) + middle + close.repeat(DEEP);
const generated = [
  ["deep.json", deep("[", "", "]"), "yaml", "error"],
  ["deep-object.json", deep('{"a":', "1", "}"), "toml", "error"],
  ["deep-flow.yaml", deep("[", "", "]"), "json", "error"],
  ["deep-dash.yaml", "- ".repeat(DEEP) + "x\n", "json", "error"],
  ["deep-array.toml", "a = " + deep("[", "1", "]"), "json", "error"],
  ["deep-dotted.toml", "a.".repeat(DEEP) + "a = 1\n", "json", "error"],
  ["deep.xml", deep("<a>", "x", "</a>"), "json", "error"],
  ["deep-quote.md", ">".repeat(DEEP) + " x\n", "html", "ok"],
  ["deep-list.md", "- ".repeat(DEEP) + "x\n", "docx", "ok"],
];
for (const [name, text, to, expect] of generated) {
  await hostile(name, new TextEncoder().encode(text), to, expect);
}
check((await sublime.convert(csv, "csv", "json")).status === "converted", "csv -> json after the hostile corpus");

// --- Crashes: a trap ends every worker, and the next call has new ones ---
await sublime.addFont(droid);
const onThread = await sublime.crash("thread");
check(onThread.length > 0, "a trap on a thread is reported");
const afterThread = await sublime.convert(heic, "heic", "jpeg");
check(afterThread.status.startsWith("converted") && afterThread.bytes.length === jpeg.bytes.length, `heic -> jpeg after a trap on a thread: ${afterThread.status} ${afterThread.message}`);
check((await sublime.fonts()).length === 0, "the new memory holds no fonts");
const inConverter = await sublime.crash("converter");
check(inConverter.length > 0, "a trap in the conversion worker is reported");
await sublime.ready();
check((await sublime.convert(csv, "csv", "json")).status === "converted", "csv -> json after a trap in the conversion worker");
// A pool too small for a conversion grows instead of failing it.
const narrow = await SublimeThreads.load(read(threadedPath), { threads: 4, pool: 1 });
const grown = await narrow.convert(png.bytes, "png", "jpeg");
check(grown.status.startsWith("converted") && narrow.workers > 2, `a pool of one grows: ${grown.status} ${grown.message}, ${narrow.workers} workers`);
narrow.close();
check(await narrow.formats().then(() => false, () => true), "a closed Sublime rejects");
sublime.close();

// --- The fallback: no shared memory (a page that is not cross-origin isolated) ---
globalThis.crossOriginIsolated = false;
check(!SublimeThreads.supported(), "threads are not supported without isolation");
for (const [path, name] of [[fastPath, "sublime-fast.wasm"], [smallPath, "sublime.wasm"]]) {
  // Bytes carry no name; a URL would give `module` the file's.
  const single = await SublimeThreads.load(read(threadedPath), { fallback: [read(path)] });
  check(!single.threaded && single.threads === 1 && single.workers === 1, `${name} as the fallback runs on one worker`);
  const same = await single.convert(heic, "heic", "jpeg");
  check(same.status.startsWith("converted") && same.bytes.length === jpeg.bytes.length && same.bytes.every((byte, index) => byte === jpeg.bytes[index]), `${name} as the fallback converts heic -> jpeg to the same bytes`);
  check((await single.formats()).length === formats.length, `${name} as the fallback lists the formats`);
  const trapped = await single.crash("converter");
  check(trapped.length > 0 && (await single.convert(csv, "csv", "json")).status === "converted", `${name} as the fallback recovers from a trap`);
  single.close();
}
const none = await SublimeThreads.load(read(threadedPath), { fallback: false }).then(() => "", (error) => error.message);
check(none.includes("Cross-Origin-Embedder-Policy"), `without a fallback, load says which headers are missing: ${none}`);
delete globalThis.crossOriginIsolated;

if (failures.length) {
  console.error("threads test failed:\n  " + failures.join("\n  "));
  process.exit(1);
}
console.log(`sublime-threads.wasm: ${readFileSync(threadedPath).length} bytes; smoke, hostile inputs, crashes and the fallback passed`);
