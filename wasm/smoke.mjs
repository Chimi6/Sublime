// Proves the module in the browser's execution model under node: loads it,
// lists formats and paths, converts fixtures, and checks the results.
// Run from the repository root after building the crate for wasm32.
import { readFileSync } from "node:fs";
import { Sublime } from "./sublime.js";

// The module to test: the release build, or the path given (the fast build).
const wasmPath = process.argv[2] ?? new URL("./target/wasm32-unknown-unknown/release/sublime_wasm.wasm", import.meta.url);
const sublime = await Sublime.load(readFileSync(wasmPath));
const failures = [];
const check = (condition, what) => { if (!condition) failures.push(what); };

const formats = sublime.formats();
check(formats.some(f => f.id === "pages"), "formats lists pages");
check(sublime.paths().some(p => p.from === "pages" && p.to === "docx"), "paths lists pages -> docx");

// formats() carries each format's options as data a page builds controls from.
const optionNames = (id, key) => formats.find(f => f.id === id)[key].map(option => option.name).join(",");
check(formats.every(f => Array.isArray(f.read_options) && Array.isArray(f.write_options)), "every format lists its options");
const quality = formats.find(f => f.id === "jpeg").write_options.find(option => option.name === "quality");
check(quality && quality.flag === "--quality" && quality.type === "integer" && quality.min === 1 && quality.max === 100 && quality.default > 0 && quality.description.length > 10, `jpeg quality option: ${JSON.stringify(quality)}`);
const effort = formats.find(f => f.id === "png").write_options.find(option => option.name === "effort");
check(effort && effort.type === "choice" && effort.values.join(",") === "fast,balanced,max" && effort.default === "balanced", `png effort option: ${JSON.stringify(effort)}`);
check(optionNames("pdf", "read_options") === "page", `pdf read options: ${optionNames("pdf", "read_options")}`);
// --font names a file; the module takes fonts through addFont instead.
check(!optionNames("pdf", "write_options").split(",").includes("font"), `pdf write options leave font out: ${optionNames("pdf", "write_options")}`);
check(optionNames("csv", "read_options") === "delimiter" && optionNames("xlsx", "read_options") === "sheet", "csv and xlsx read options");

const pages = new Uint8Array(readFileSync("tests/fixtures/pages/text-styles.pages"));
const started = performance.now();
const docx = sublime.convert(pages, "pages", "docx");
const elapsed = performance.now() - started;
check(docx.status === "converted-with-loss", `pages -> docx status ${docx.status}: ${docx.message}`);
check(docx.bytes[0] === 0x50 && docx.bytes[1] === 0x4b, "docx output is a ZIP");
check(docx.bytes.length > 2000, "docx output has content");

const markdown = sublime.convert(pages, "pages", "markdown");
const text = new TextDecoder().decode(markdown.bytes);
check(text.startsWith("# Text Styles"), "pages -> markdown starts with the title");

// A two-hop path runs sequentially in memory.
const events = sublime.convert(pages, "pages", "markdown-json");
check(events.status.startsWith("converted") && events.bytes.length > 100, `pages -> markdown-json: ${events.status} ${events.message}`);

// Word input: Apple's own export of the lists fixture reads back as Markdown.
const word = new Uint8Array(readFileSync("tests/fixtures/pages/reference/lists.docx"));
const fromWord = sublime.convert(word, "docx", "markdown");
check(fromWord.status === "converted-with-loss", `docx -> markdown status ${fromWord.status}: ${fromWord.message}`);
check(new TextDecoder().decode(fromWord.bytes).startsWith("# Lists"), "docx -> markdown starts with the title");
check(new TextDecoder().decode(fromWord.bytes).includes("  - Nested bullet under the second\n"), "docx -> markdown keeps nested lists");

// EPUB: a book written (its modification time without a clock) and read back.
const book = sublime.convert(word, "docx", "epub");
check(book.status === "converted-with-loss" && new TextDecoder().decode(book.bytes.slice(38, 58)) === "application/epub+zip", `docx -> epub: ${book.status} ${book.message}`);
const fromBook = sublime.convert(book.bytes, "epub", "markdown");
check(new TextDecoder().decode(fromBook.bytes).includes("# Lists"), `epub -> markdown: ${fromBook.status} ${fromBook.message}`);

// ODS: rows written as a spreadsheet, typed, and read back as shown.
const sheetCsv = new TextEncoder().encode("name,amount,day\nAnn,1234.5,2024-01-05\n");
const spreadsheet = sublime.convert(sheetCsv, "csv", "ods");
check(new TextDecoder().decode(spreadsheet.bytes.slice(38, 84)) === "application/vnd.oasis.opendocument.spreadsheet", `csv -> ods: ${spreadsheet.status} ${spreadsheet.message}`);
const fromSheet = sublime.convert(spreadsheet.bytes, "ods", "csv");
check(new TextDecoder().decode(fromSheet.bytes) === "name,amount,day\nAnn,1234.5,2024-01-05\n", `ods -> csv: ${fromSheet.status} ${fromSheet.message}`);

// N64: a ROM's bytes reordered, and a byte-swapped ROM given as z64
// read by its header.
const rom = new Uint8Array(4096).map((_, index) => index * 7);
rom.set([0x80, 0x37, 0x12, 0x40]);
const swapped = sublime.convert(rom, "z64", "v64");
check(swapped.status === "converted" && swapped.bytes[0] === 0x37 && swapped.bytes[5] === rom[4] && swapped.bytes.length === 4096, `z64 -> v64: ${swapped.status} ${swapped.message}`);
const little = sublime.convert(swapped.bytes, "z64", "n64");
check(little.bytes[0] === 0x40 && little.bytes[3] === 0x80 && little.bytes[7] === rom[4], `v64 named z64 -> n64: ${little.status} ${little.message}`);

// HEIC: a tiled iPhone-style photo decodes without threads, to PNG and
// (as its own YCbCr) to JPEG.
const heic = new Uint8Array(readFileSync("tests/fixtures/heic/apple-photo.heic"));
const png = sublime.convert(heic, "heic", "png");
check(png.status.startsWith("converted") && png.bytes[1] === 0x50 && png.bytes.length > 100000, `heic -> png: ${png.status} ${png.message}`);
const jpg = sublime.convert(heic, "heic", "jpeg");
check(jpg.status.startsWith("converted") && jpg.bytes[0] === 0xff && jpg.bytes[1] === 0xd8, `heic -> jpeg: ${jpg.status} ${jpg.message}`);
// And written back without threads: the encoder's rows on one worker.
const again = sublime.convert(png.bytes, "png", "heic", { quality: 60, effort: "fast" });
const brand = new TextDecoder().decode(again.bytes.slice(4, 12));
check(again.status.startsWith("converted") && brand === "ftypheic", `png -> heic: ${again.status} ${again.message}`);
const back = sublime.convert(again.bytes, "heic", "png");
check(back.status.startsWith("converted") && back.bytes[1] === 0x50, `heic -> png of our own file: ${back.status} ${back.message}`);

const csv = new TextEncoder().encode("a,b\n1,2\n");
const json = sublime.convert(csv, "csv", "json");
check(new TextDecoder().decode(json.bytes).includes("\"a\""), "csv -> json");
// Options: one the conversion does not use is a warning; a bad value fails.
const unused = sublime.convert(csv, "csv", "json", { quality: 50 });
check(unused.status === "converted" && unused.warnings.length === 1 && unused.warnings[0].includes("quality"), `unused option warns: ${unused.warnings}`);
check(json.warnings.length === 0, "no options, no warnings");
const bad = sublime.convert(csv, "csv", "json", { effort: "turbo" });
check(bad.status === "failed" && bad.message.includes("effort"), `bad effort fails: ${bad.message}`);
check(sublime.convert(csv, "csv", "nope").status === "unknown-format", "unknown format id");
// Every format now reaches every other: rows reach Pages as a table.
const table = sublime.convert(csv, "csv", "pages");
check(table.status.startsWith("converted") && table.bytes[0] === 0x50 && table.bytes[1] === 0x4b, `csv -> pages: ${table.status} ${table.message}`);

// A document's tables into a one-table format come back as a ZIP of CSVs;
// into a workbook, as one workbook.
const tables = new TextEncoder().encode("# A\n\n| x |\n|---|\n| 1 |\n\n# B\n\n| y |\n|---|\n| 2 |\n");
const split = sublime.convert(tables, "markdown", "csv");
const zipped = new TextDecoder().decode(split.bytes);
check(split.parts === 2 && split.bytes[0] === 0x50 && split.bytes[1] === 0x4b && zipped.includes("A.csv") && zipped.includes("B.csv"), `markdown -> csv with two tables is a ZIP: ${split.status} ${split.message}`);
const sheets = sublime.convert(tables, "markdown", "json");
check(new TextDecoder().decode(sheets.bytes) === '{"A":[{"x":"1"}],"B":[{"y":"2"}]}', "markdown -> json keeps both tables");

// PDF and fonts. Nothing is installed in the module, so text outside the
// standard fonts is `?` and reported until the host adds a font for it.
const mixed = new TextEncoder().encode("# Héllo Привет 日本語\n");
const textOf = (pdf) => new TextDecoder().decode(sublime.convert(pdf, "pdf", "text").bytes).trim();
check(sublime.fonts().length === 0, "no fonts to begin with");
const bare = sublime.convert(mixed, "markdown", "pdf");
check(bare.status === "converted-with-loss" && textOf(bare.bytes) === "Héllo ?????? ???", `markdown -> pdf without fonts: ${bare.status} ${textOf(bare.bytes)}`);
check(bare.losses.length === 1 && bare.losses[0] === "9 characters no supplied font covers set as ?: Cyrillic 6, Han 3 (Привет日本語)", `missing fonts are reported: ${JSON.stringify(bare.losses)}`);
check(bare.message.includes("addFont") && bare.message.includes(bare.losses[0]) && !bare.message.includes("this machine"), `the message says where fonts come from: ${bare.message}`);
check(JSON.stringify(bare.uncovered) === '{"characters":9,"scripts":[{"script":"Cyrillic","characters":6},{"script":"Han","characters":3}],"sample":"Привет日本語"}', `the result names the scripts to fetch: ${JSON.stringify(bare.uncovered)}`);
check(sublime.convert(csv, "csv", "json").uncovered === null && sublime.convert(csv, "csv", "json").losses.length === 0, "nothing uncovered outside PDF");
const needed = sublime.uncovered("# Héllo Привет 日本語\n");
check(needed.characters === 9 && JSON.stringify(needed.scripts) === '[{"script":"Cyrillic","characters":6},{"script":"Han","characters":3}]' && needed.sample === "Привет日本語", `uncovered names the scripts: ${JSON.stringify(needed)}`);
check(sublime.uncovered("Plain café – “fine”").characters === 0, "WinAnsi text needs no font");

// Fonts added after conversions have run: TrueType for Cyrillic, then a
// CID-keyed CFF font for Japanese (tests/fixtures/fonts/README.md).
const droid = new Uint8Array(readFileSync("tests/fixtures/fonts/DroidSans.ttf"));
const noto = new Uint8Array(readFileSync("tests/fixtures/fonts/NotoSansCJKjp-Subset.otf"));
const added = sublime.addFont(droid);
check(added.family === "Droid Sans" && added.outlines === "truetype" && added.bytes === droid.length && added.face === 0, `addFont describes the font: ${JSON.stringify(added)}`);
const half = sublime.convert(mixed, "markdown", "pdf");
check(textOf(half.bytes) === "Héllo Привет ???" && half.losses[0].includes("3 characters") && half.uncovered.scripts.length === 1 && half.uncovered.scripts[0].script === "Han", `one font covers its script only: ${textOf(half.bytes)} ${JSON.stringify(half.losses)}`);
check(JSON.stringify(sublime.uncovered("Привет 日本語").scripts) === '[{"script":"Han","characters":3}]', "uncovered follows the fonts held");
check(sublime.addFont(noto).outlines === "cff", "a CID-keyed CFF font is accepted");
sublime.addFont(droid);
check(sublime.fonts().map(font => font.family).join("|") === "Droid Sans|Noto Sans CJK JP", `fonts lists them once each, in order: ${JSON.stringify(sublime.fonts())}`);
const full = sublime.convert(mixed, "markdown", "pdf");
check(textOf(full.bytes) === "Héllo Привет 日本語" && full.losses.length === 0 && full.uncovered === null, `markdown -> pdf with fonts: ${textOf(full.bytes)} ${JSON.stringify(full.losses)}`);
check(full.bytes.length < droid.length / 4, `the fonts are subset: ${full.bytes.length} bytes`);
check(sublime.uncovered("Привет 日本語").characters === 0, "nothing uncovered with both fonts");
// Other document formats reach PDF through the same fonts.
const html = sublime.convert(new TextEncoder().encode("<p>Привет, <b>日本語</b></p>"), "html", "pdf");
check(textOf(html.bytes) === "Привет, 日本語" && html.losses.length === 0, `html -> pdf with fonts: ${textOf(html.bytes)}`);
// What cannot be embedded is refused when added, with the reason.
const refused = (bytes) => { try { sublime.addFont(bytes); return ""; } catch (error) { return error.message; } };
check(refused(new TextEncoder().encode("not a font at all")).includes("not a TrueType or OpenType font"), `junk is refused: ${refused(new TextEncoder().encode("not a font at all"))}`);
check(refused(new TextEncoder().encode("wOF2 and so on")).includes("WOFF"), "WOFF is refused by name");
check(refused(droid.slice(0, 4000)).length > 0 && refused(new Uint8Array(0)).length > 0, "a cut-off font and an empty one are refused");
check(sublime.fonts().length === 2, "a refused font is not held");
const viaOption = sublime.convert(mixed, "markdown", "pdf", { font: "x.ttf" });
check(viaOption.status === "failed" && viaOption.message.includes("addFont"), `the font option points to addFont: ${viaOption.message}`);
sublime.clearFonts();
check(sublime.fonts().length === 0 && textOf(sublime.convert(mixed, "markdown", "pdf").bytes) === "Héllo ?????? ???", "clearFonts drops them");

// Resizing: the same option names as the command line's flags.
const width = formats.find(f => f.id === "png").write_options.find(option => option.name === "width");
check(width && width.type === "integer" && width.min === 1 && width.max > 1000, `png width option: ${JSON.stringify(width)}`);
const fit = formats.find(f => f.id === "jpeg").write_options.find(option => option.name === "fit");
check(fit && fit.type === "choice" && fit.values.join(",") === "contain,cover,fill,inside" && fit.default === "contain", `jpeg fit option: ${JSON.stringify(fit)}`);
const scale = formats.find(f => f.id === "webp").write_options.find(option => option.name === "scale");
check(scale && scale.type === "number" && scale.min === 0, `webp scale option: ${JSON.stringify(scale)}`);
check(optionNames("ico", "write_options").split(",").includes("sizes") && !optionNames("png", "write_options").split(",").includes("sizes"), "only ico takes sizes");
const source = new Uint8Array(readFileSync("tests/fixtures/png/basn2c08.png"));
const thumb = sublime.convert(source, "png", "jpeg", { width: 64 });
const jpegSize = bytes => {
  for (let at = 2; at + 9 < bytes.length;) {
    if (bytes[at + 1] >= 0xc0 && bytes[at + 1] <= 0xc2) return [bytes[at + 7] << 8 | bytes[at + 8], bytes[at + 5] << 8 | bytes[at + 6]];
    at += 2 + (bytes[at + 2] << 8 | bytes[at + 3]);
  }
  return null;
};
check(thumb.status === "converted-with-loss" && String(jpegSize(thumb.bytes)) === "64,64", `png -> jpeg at width 64: ${thumb.status} ${jpegSize(thumb.bytes)} ${thumb.message}`);
check(thumb.losses.some(loss => String(loss.description ?? loss).includes("resized from 32x32 to 64x64")), `the resize is reported: ${JSON.stringify(thumb.losses)}`);
const own = sublime.convert(source, "png", "png", { width: 16, height: 8, fit: "cover" });
check(own.status === "converted-with-loss" && own.bytes[19] === 16 && own.bytes[23] === 8, `png -> png covering 16x8: ${own.status} ${own.message}`);
const icon = sublime.convert(source, "png", "ico", { sizes: [16, 24] });
check(icon.status.startsWith("converted") && icon.bytes[4] === 2 && icon.bytes[6] === 16 && icon.bytes[22] === 24, `png -> ico of sizes 16 and 24: ${icon.status} ${icon.message}`);
const clash = sublime.convert(source, "png", "jpeg", { width: 64, scale: 0.5 });
check(clash.status === "failed" && clash.message.includes("scale"), `width and scale together are refused: ${clash.message}`);
const zero = sublime.convert(source, "png", "jpeg", { width: 0 });
check(zero.status === "failed", `a width of 0 is refused: ${zero.message}`);
const notImage = sublime.convert(new TextEncoder().encode("a,b\n1,2\n"), "csv", "json", { width: 10 });
check(notImage.warnings.some(warning => warning.includes("width has no effect")), `width on csv -> json is warned of: ${JSON.stringify(notImage.warnings)}`);

// Audio: a WAV into FLAC and back is the same bytes; the module's output is a
// buffer, so the FLAC carries its signature (the stream description is amended
// once the stream is whole); tags stored after the samples are found, since
// the input is all in memory; float audio into FLAC is reported as a loss.
const wave = new Uint8Array(readFileSync("tests/fixtures/wav/pcm16-stereo.wav"));
// (A status of "converted-with-loss" is the path's declared fidelity; what was lost is in `losses`.)
const clean = result => result.status.startsWith("converted") && result.losses.length === 0;
const expectedSamples = readFileSync("tests/fixtures/wav/expected.txt", "utf8").split("\n").find(line => line.startsWith("pcm16-stereo.wav ")).split(" ")[5];
for (const effort of ["fast", "balanced", "max"]) {
  const flac = sublime.convert(wave, "wav", "flac", { effort });
  const hex = Array.from(flac.bytes.slice(26, 42), byte => byte.toString(16).padStart(2, "0")).join("");
  check(clean(flac) && new TextDecoder().decode(flac.bytes.slice(0, 4)) === "fLaC", `wav -> flac (${effort}): ${flac.status} ${flac.message}`);
  check(hex === expectedSamples, `wav -> flac (${effort}) is signed: ${hex}`);
  check(flac.bytes.length < wave.length, `wav -> flac (${effort}) is smaller: ${flac.bytes.length} of ${wave.length}`);
  const back = sublime.convert(flac.bytes, "flac", "wav");
  check(clean(back) && back.bytes.length === wave.length && back.bytes.every((byte, index) => byte === wave[index]), `flac -> wav (${effort}) gives the WAV back: ${back.status} ${back.message}`);
}
const aiff = sublime.convert(wave, "wav", "aiff");
const fromAiff = sublime.convert(aiff.bytes, "aiff", "wav");
check(clean(aiff) && clean(fromAiff) && fromAiff.bytes.every((byte, index) => byte === wave[index]), `wav -> aiff -> wav: ${aiff.status} ${fromAiff.status}`);
const tagged = sublime.convert(new Uint8Array(readFileSync("tests/fixtures/wav/tags-after-data.wav")), "wav", "flac");
check(clean(tagged) && new TextDecoder().decode(tagged.bytes).includes("TITLE=A Title"), `tags after the samples reach the FLAC: ${tagged.status} ${JSON.stringify(tagged.losses)}`);
const float = sublime.convert(new Uint8Array(readFileSync("tests/fixtures/wav/float32-stereo.wav")), "wav", "flac");
check(float.status === "converted-with-loss" && float.losses.length === 1 && float.losses[0].includes("32-bit float samples converted to 24-bit integer"), `float -> flac reports its loss: ${float.status} ${JSON.stringify(float.losses)}`);
check(formats.find(f => f.id === "flac").write_options.map(option => option.name).join(",") === "effort", "flac write options");

console.log(`sublime.wasm: ${readFileSync(wasmPath).length} bytes; pages -> docx on text-styles.pages in ${elapsed.toFixed(1)} ms`);
if (failures.length) {
  console.error("smoke test failed:\n  " + failures.join("\n  "));
  process.exit(1);
}
console.log("smoke test passed");
