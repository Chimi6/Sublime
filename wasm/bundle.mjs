// Tests a bundle: a module built with some format families only
// (`--features images,heic`). It lists those families' formats and no
// others, says "not in this build" of the rest, converts a sample of each
// family it has, ends the hostile corpus's cases it can read cleanly, and,
// given the fast build too, writes the same bytes from both. Run from the
// repository root:
//   node wasm/bundle.mjs <families> <module.wasm> [<fast-module.wasm>]
// with <families> comma separated (`images,heic`).
import { readFileSync } from "node:fs";
import { Sublime } from "./sublime.js";

// The formats of each family, as src/families.rs lists them.
const FAMILIES = {
  data: ["csv", "tsv", "json", "jsonl", "yaml", "toml", "xml"],
  spreadsheets: ["xlsx", "ods"],
  documents: ["markdown", "markdown-json", "html", "text", "docx", "odt", "rtf", "epub"],
  pdf: ["pdf"],
  iwork: ["pages", "pages-json", "numbers"],
  images: ["png", "jpeg", "webp", "bmp", "tga", "qoi", "pbm", "pgm", "ppm", "pam", "ico", "cur", "tiff"],
  heic: ["heic"],
  game: ["z64", "v64", "n64"],
};

const [familyList, smallPath, fastPath] = process.argv.slice(2);
const families = familyList.split(",");
if (families.includes("heic") && !families.includes("images")) families.push("images");
for (const family of families) {
  if (!FAMILIES[family]) throw new Error(`no family ${family}`);
}
const has = (...needed) => needed.every((family) => families.includes(family));
const small = await Sublime.load(readFileSync(smallPath));
const fast = fastPath ? await Sublime.load(readFileSync(fastPath)) : null;
const failures = [];
const check = (condition, what) => { if (!condition) failures.push(what); };
const read = (path) => new Uint8Array(readFileSync(`tests/fixtures/${path}`));
const encode = (text) => new TextEncoder().encode(text);
const decode = (bytes) => new TextDecoder().decode(bytes);

// What it lists: formats of the families named only, some of each.
const listed = small.formats().map((format) => format.id);
const inFamilies = new Set(families.flatMap((family) => FAMILIES[family]));
for (const id of listed) check(inFamilies.has(id), `lists ${id}, of a family left out`);
for (const family of families) {
  check(FAMILIES[family].some((id) => listed.includes(id)), `lists nothing of ${family}`);
}
check(small.paths().every((path) => listed.includes(path.from) && listed.includes(path.to)), "paths name only listed formats");

// What it says of the rest.
const absent = Object.values(FAMILIES).flat().filter((id) => !listed.includes(id));
for (const id of absent) {
  const result = small.convert(encode("x"), id, listed[0]);
  check(result.status === "unknown-format" && result.message.includes("is not in this build"), `${id} -> ${listed[0]}: ${result.status} ${result.message}`);
  const back = small.convert(encode("x"), listed[0], id);
  check(back.status === "unknown-format" && back.message.includes("is not in this build"), `${listed[0]} -> ${id}: ${back.status} ${back.message}`);
}
check(small.formatFor("x.unknown-extension") === null, "an unknown extension has no format");

// A sample of each family: converted, and the same from the fast build.
const convert = (name, bytes, from, to, options = {}) => {
  const result = small.convert(bytes, from, to, options);
  if (!result.status.startsWith("converted")) {
    failures.push(`${name} ${from} -> ${to}: ${result.status} ${result.message}`);
    return result.bytes;
  }
  if (fast) {
    const other = fast.convert(bytes, from, to, options);
    const same = other.status === result.status && other.bytes.length === result.bytes.length
      && other.bytes.every((byte, index) => byte === result.bytes[index]);
    check(same, `${name} ${from} -> ${to}: the small and fast builds differ`);
  }
  return result.bytes;
};

if (has("images")) {
  const png = read("png/basn6a08.png");
  const jpeg = convert("basn6a08", png, "png", "jpeg");
  check(jpeg[0] === 0xff && jpeg[1] === 0xd8, "png -> jpeg is a JPEG");
  convert("basn6a08", jpeg, "jpeg", "png");
  const webp = convert("basn6a08", png, "png", "webp", { effort: "fast" });
  check(decode(webp.slice(8, 12)) === "WEBP", "png -> webp is a WebP");
  convert("gradient", read("webp/gradient-100x75-lossless-m4.webp"), "webp", "png");
  for (const to of ["bmp", "tga", "qoi", "ppm", "pam", "ico", "tiff"]) {
    const bytes = convert("basn6a08", png, "png", to);
    convert("basn6a08", bytes, to, "png");
  }
  convert("edges", read("jpeg/edges-100x75-q100-444.jpg"), "jpeg", "webp");
}
if (has("heic")) {
  const heic = read("heic/apple-photo.heic");
  const png = convert("apple-photo", heic, "heic", "png");
  const again = convert("apple-photo", png, "png", "heic", { quality: 60, effort: "fast" });
  check(decode(again.slice(4, 12)) === "ftypheic", "png -> heic is a HEIC");
}
if (has("images", "pdf")) {
  const pdf = convert("basn6a08", read("png/basn6a08.png"), "png", "pdf");
  check(decode(pdf.slice(0, 5)) === "%PDF-", "png -> pdf is a PDF");
  convert("basn6a08", pdf, "pdf", "png");
}
if (has("data")) {
  const json = convert("rows", encode("a,b\n1,2\n"), "csv", "json");
  check(decode(json).includes("\"a\""), "csv -> json");
  convert("rows", json, "json", "yaml");
  convert("numbers", read("toml/numbers.toml"), "toml", "json");
  convert("rows", json, "json", "xml");
  convert("rows", encode("a,b\n1,2\n"), "csv", "tsv");
}
if (has("data", "spreadsheets")) {
  const rows = encode("name,amount,day\nAnn,1234.5,2024-01-05\n");
  for (const book of ["xlsx", "ods"]) {
    const bytes = convert("rows", rows, "csv", book);
    check(decode(convert("rows", bytes, book, "csv")) === decode(rows), `csv -> ${book} -> csv keeps the rows`);
  }
  convert("date1904", read("xlsx/date1904.xlsx"), "xlsx", "json");
  convert("sheets", read("ods/sheets.ods"), "ods", "xlsx");
}
if (has("documents")) {
  const word = read("pages/reference/lists.docx");
  check(decode(convert("lists", word, "docx", "markdown")).startsWith("# Lists"), "docx -> markdown starts with the title");
  const book = convert("lists", word, "docx", "epub");
  check(decode(convert("lists", book, "epub", "markdown")).includes("# Lists"), "epub -> markdown");
  convert("sample", read("markdown/sample.md"), "markdown", "html");
  convert("sample", read("markdown/sample.md"), "markdown", "odt");
  convert("sample", read("markdown/sample.md"), "markdown", "rtf");
}
if (has("documents", "pdf")) {
  const pdf = convert("sample", read("markdown/sample.md"), "markdown", "pdf");
  check(decode(pdf.slice(0, 5)) === "%PDF-", "markdown -> pdf is a PDF");
  convert("sample", pdf, "pdf", "text");
  const added = small.addFont(read("fonts/DroidSans.ttf"));
  check(added.family === "Droid Sans", `addFont reads a font: ${JSON.stringify(added)}`);
  small.clearFonts();
}
if (!has("pdf")) {
  let refused = "";
  try { small.addFont(read("fonts/DroidSans.ttf")); } catch (error) { refused = error.message; }
  check(refused.includes("not in this build"), `addFont without PDF: ${refused}`);
  check(small.uncovered("Привет").characters === 0, "uncovered without PDF finds nothing");
}
if (has("documents", "iwork")) {
  const pages = read("pages/text-styles.pages");
  check(decode(convert("text-styles", pages, "pages", "markdown")).startsWith("# Text Styles"), "pages -> markdown");
  convert("text-styles", pages, "pages", "docx");
}
if (has("game")) {
  const rom = new Uint8Array(4096).map((_, index) => index * 7);
  rom.set([0x80, 0x37, 0x12, 0x40]);
  convert("rom", rom, "z64", "v64");
}

// The hostile corpus: every case this build reads ends as it should.
const directory = "tests/fixtures/hostile";
let hostile = 0;
for (const line of readFileSync(`${directory}/cases.txt`, "utf8").split("\n")) {
  if (!line.trim() || line.startsWith("#")) continue;
  const [name, to, expect] = line.trim().split(/\s+/);
  const from = small.formatFor(name);
  const target = small.formatFor(`x.${to}`);
  if (!from || !target) continue;
  const result = small.convert(new Uint8Array(readFileSync(`${directory}/${name}`)), from, target);
  if (result.status === "no-path") continue;
  hostile += 1;
  const ended = result.status.startsWith("converted") ? "ok" : "error";
  check(!result.crashed && ended === expect, `hostile ${name} -> ${to}: ${result.status} ${result.message}, expected ${expect}`);
}

if (failures.length) {
  console.error(`bundle ${familyList}: ${failures.length} failure(s)\n  ` + failures.join("\n  "));
  process.exit(1);
}
console.log(`bundle ${familyList}: ${listed.length} formats, ${absent.length} not in this build, ${hostile} hostile cases; passed`);
