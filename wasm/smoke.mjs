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
check(optionNames("pdf", "read_options") === "page,pages,dpi", `pdf read options: ${optionNames("pdf", "read_options")}`);
// --font names a file; the module takes fonts through addFont instead.
check(!optionNames("pdf", "write_options").split(",").includes("font"), `pdf write options leave font out: ${optionNames("pdf", "write_options")}`);
check(optionNames("csv", "read_options") === "delimiter" && optionNames("xlsx", "read_options") === "sheet", "csv and xlsx read options");

const pages = new Uint8Array(readFileSync("tests/fixtures/pages/text-styles.pages"));
const started = performance.now();
const docx = sublime.convert(pages, "pages", "docx");
const elapsed = performance.now() - started;
// The status is this file's: the path may lose something of some documents
// (its message says what) and lost nothing of this one.
check(docx.status === "converted" && docx.losses.length === 0 && docx.message.includes("carry over"), `pages -> docx status ${docx.status}: ${docx.message}`);
// So with a picture: 8-bit PPM to PNG is lossless for this file though the
// path is not for every file (wider samples), and the command line exits 0;
// into JPEG, which loses something of every picture, it is with loss.
const tiny = new Uint8Array(15 + 64 * 48 * 3).map((_, index) => (index * 37) & 255);
tiny.set(new TextEncoder().encode("P6\n64 48\n255\n"));
const tinyPng = sublime.convert(tiny, "ppm", "png");
check(tinyPng.status === "converted" && tinyPng.losses.length === 0 && tinyPng.bytes[1] === 0x50, `8-bit ppm -> png loses nothing: ${tinyPng.status} ${tinyPng.message}`);
check(sublime.convert(tiny, "ppm", "jpeg").status === "converted-with-loss", "ppm -> jpeg is with loss for every file");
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
// Pictures into HTML: by file name from a book unless asked, by path or in the page.
const pictureBook = new Uint8Array(readFileSync("tests/fixtures/epub/pandoc-images.epub"));
const pictureSource = (options) => /<img src="([^"]*)/.exec(new TextDecoder().decode(sublime.convert(pictureBook, "epub", "html", options).bytes))[1];
check(pictureSource() === "file0.png", `epub -> html names pictures: ${pictureSource().slice(0, 60)}`);
check(pictureSource({ images: "names" }) === "EPUB/media/file0.png", "images: names gives the path in the book");
check(pictureSource({ images: "embed" }).startsWith("data:image/png;base64,"), "images: embed puts the picture in the page");
check(sublime.convert(pictureBook, "epub", "html", { images: "names" }).losses.some((loss) => loss.includes("3 pictures were left out")), "pictures only named are a loss");
check(sublime.formats().find((format) => format.id === "html").write_options.some((option) => option.name === "images" && option.values.join() === "embed,names"), "html lists images");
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

// SQLite: a table picked by name; and one file where there may be two.
const database = new Uint8Array(readFileSync("tests/fixtures/sqlite/logged.db"));
const databaseTable = sublime.convert(database, "sqlite", "csv", { sheet: "T" });
check(new TextDecoder().decode(databaseTable.bytes).startsWith("id,x\n1,first 0\n"), `sqlite -> csv: ${databaseTable.status} ${databaseTable.message}`);
check(databaseTable.warnings.length === 1 && databaseTable.warnings[0].includes("write-ahead log mode"), `a database without its log is warned of: ${JSON.stringify(databaseTable.warnings)}`);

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

// SVG: drawn from its vectors at the size asked for, its text in the fonts
// added and, with none, left out by name.
const drawing = new TextEncoder().encode('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 60 20"><rect width="10" height="20" fill="#f00"/><text x="20" y="15" font-family="Droid Sans">Hi</text><image href="https://example.com/a.png" width="5" height="5"/></svg>');
const pngWidth = (png) => new DataView(png.buffer, png.byteOffset).getUint32(16);
const unset = sublime.convert(drawing, "svg", "png", { width: 600 });
check(unset.status === "converted-with-loss" && pngWidth(unset.bytes) === 600, `svg -> png at 600 wide: ${unset.status} ${unset.message}`);
check(unset.uncovered?.characters === 2 && unset.uncovered.scripts[0].script === "Latin", `svg text with no font is named: ${JSON.stringify(unset.uncovered)}`);
check(unset.losses.some((loss) => loss.includes("linked by file name or address")), `a linked picture is not fetched: ${JSON.stringify(unset.losses)}`);
sublime.addFont(droid);
const set = sublime.convert(drawing, "svg", "png", { width: 600 });
check(set.uncovered === null && set.losses.length === 1 && set.bytes.length !== unset.bytes.length, `svg text with its font: ${JSON.stringify(set.losses)}`);
sublime.clearFonts();
check(!optionNames("svg", "read_options").split(",").includes("font"), `svg read options leave font out: ${optionNames("svg", "read_options")}`);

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
// MP3: written at a quality or a constant bitrate and read back as long as
// what went in, to the sample; samples in hand (an AudioBuffer's channels,
// interleaved floats or 16-bit integers) give the bytes their WAV gives.
check(formats.find(f => f.id === "mp3").write_options.map(option => option.name).join(",") === "quality,bitrate,effort", "mp3 write options");
const mp3 = sublime.convert(wave, "wav", "mp3", { quality: 80 });
check(mp3.status === "converted-with-loss" && mp3.losses.length === 0 && mp3.bytes[0] === 0xFF, `wav -> mp3: ${mp3.status} ${mp3.message}`);
check(mp3.bytes.length < wave.length / 4, `wav -> mp3 is smaller: ${mp3.bytes.length} of ${wave.length}`);
const fromMp3 = sublime.convert(mp3.bytes, "mp3", "wav");
check(fromMp3.status.startsWith("converted") && fromMp3.bytes.length === wave.length, `mp3 -> wav is as long as the WAV: ${fromMp3.bytes.length} of ${wave.length}`);
const constant = sublime.convert(wave, "wav", "mp3", { bitrate: 128 });
check(constant.status === "converted-with-loss" && constant.bytes.length !== mp3.bytes.length, `wav -> mp3 at 128 kbps: ${constant.status} ${constant.message}`);
check(sublime.convert(wave, "wav", "mp3", { bitrate: 100 }).status === "failed", "a bitrate MP3 does not have is refused");
// pcm16-stereo.wav: a 44-byte header, then interleaved 16-bit frames at 44.1 kHz.
const waveData = wave.slice(wave.length - (wave.length - 44 - ((wave.length - 44) % 4)));
const frames16 = new Int16Array(waveData.buffer, 0, waveData.length >> 1);
const sameAs = (result, what) => check(result.status === "converted-with-loss" && result.bytes.length === mp3.bytes.length, `encodeAudio (${what}): ${result.status} ${result.bytes?.length} of ${mp3.bytes.length} ${result.message}`);
sameAs(sublime.encodeAudio(frames16, { sampleRate: 44100, channels: 2 }, "mp3", { quality: 80 }), "16-bit frames");
const interleaved = Float32Array.from(frames16, sample => sample / 32768);
sameAs(sublime.encodeAudio(interleaved, { sampleRate: 44100, channels: 2 }, "mp3", { quality: 80 }), "float frames");
const left = interleaved.filter((_, index) => index % 2 === 0);
const right = interleaved.filter((_, index) => index % 2 === 1);
sameAs(sublime.encodeAudio([left, right], { sampleRate: 44100 }, "mp3", { quality: 80 }), "a channel each");
const audioBuffer = { sampleRate: 44100, numberOfChannels: 2, getChannelData: channel => [left, right][channel] };
sameAs(sublime.encodeAudio(audioBuffer, null, "mp3", { quality: 80 }), "an AudioBuffer");
const pcmFlac = sublime.encodeAudio(frames16, { sampleRate: 44100, channels: 2 }, "flac");
check(pcmFlac.status === "converted" && new TextDecoder().decode(pcmFlac.bytes.slice(0, 4)) === "fLaC", `encodeAudio -> flac: ${pcmFlac.status} ${pcmFlac.message}`);
check(sublime.encodeAudio(frames16, { sampleRate: 44100, channels: 2 }, "png").status === "no-path", "encodeAudio refuses an image format");
check(sublime.encodeAudio(frames16, { sampleRate: 96000, channels: 2 }, "mp3").status === "failed", "encodeAudio refuses a rate MP3 does not have");

console.log(`sublime.wasm: ${readFileSync(wasmPath).length} bytes; pages -> docx on text-styles.pages in ${elapsed.toFixed(1)} ms`);
// Pixels in hand (a canvas's ImageData: a Uint8ClampedArray of RGBA) go
// straight to an image writer, with no file format between.
const side = 48;
const rgbaPixels = new Uint8ClampedArray(side * side * 4);
for (let index = 0; index < side * side; index++) {
  rgbaPixels.set([index % 251, (index * 7) % 256, (index >> 3) % 256, 255], index * 4);
}
const rgbPixels = new Uint8Array(side * side * 3);
for (let index = 0; index < side * side; index++) {
  rgbPixels.set(rgbaPixels.subarray(index * 4, index * 4 + 3), index * 3);
}
const sameBytes = (one, other) => one.length === other.length && one.every((byte, index) => byte === other[index]);
// The pixels a written image decodes to, with how many channels: its PAM, less the header.
const pixelsOf = (image, from) => {
  const pam = sublime.convert(image, from, "pam").bytes;
  const header = new TextDecoder().decode(pam.subarray(0, 100));
  const depth = Number(header.match(/DEPTH (\d)/)[1]);
  return { depth, pixels: pam.subarray(pam.length - side * side * depth) };
};
for (const effortLevel of ["fast", "balanced", "max"]) {
  const direct = sublime.encodeRGBA(side, side, rgbaPixels, "png", { effort: effortLevel });
  check(direct.status === "converted" && direct.bytes[0] === 0x89 && direct.parts === 1 && !direct.crashed, `encodeRGBA -> png (${effortLevel}): ${direct.status} ${direct.message}`);
  // Opaque pixels are written without alpha, and read back as they were.
  const decoded = pixelsOf(direct.bytes, "png");
  check(decoded.depth === 3 && sameBytes(decoded.pixels, rgbPixels), `encodeRGBA -> png (${effortLevel}) reads back as the pixels given`);
}
const fromClamped = sublime.encodeRGBA(side, side, rgbaPixels, "png");
const asUint8 = new Uint8Array(rgbaPixels.buffer);
check(sameBytes(sublime.encodeRGBA(side, side, asUint8, "png").bytes, fromClamped.bytes), "encodeRGBA takes a Uint8Array");
check(sameBytes(sublime.encodeRGBA(side, side, rgbaPixels.buffer, "png").bytes, fromClamped.bytes), "encodeRGBA takes an ArrayBuffer");
check(sameBytes(sublime.encodeRGBA(side, side, new DataView(rgbaPixels.buffer), "png").bytes, fromClamped.bytes), "encodeRGBA takes a DataView");
check(sameBytes(sublime.encodeRGBA(side, side, new Uint32Array(rgbaPixels.buffer), "png").bytes, fromClamped.bytes), "encodeRGBA takes any typed array");
// A view into a larger buffer is read from its own offset.
const padded = new Uint8Array(rgbaPixels.length + 10);
padded.set(rgbaPixels, 7);
check(sameBytes(sublime.encodeRGBA(side, side, new Uint8ClampedArray(padded.buffer, 7, rgbaPixels.length), "png").bytes, fromClamped.bytes), "encodeRGBA reads a view from its offset");
check(sameBytes(sublime.encodeRGB(side, side, rgbPixels, "png").bytes, fromClamped.bytes), "encodeRGB of the same pixels writes the same PNG");
// Transparency is kept where the format holds it, and flattened onto white in JPEG.
const translucent = rgbaPixels.slice();
translucent[3] = 0;
translucent[7] = 128;
const withAlpha = pixelsOf(sublime.encodeRGBA(side, side, translucent, "png", { effort: "fast" }).bytes, "png");
check(withAlpha.depth === 4 && sameBytes(withAlpha.pixels, translucent), "encodeRGBA keeps transparency in a PNG");
const losslessWebp = pixelsOf(sublime.encodeRGBA(side, side, translucent, "webp").bytes, "webp");
check(losslessWebp.depth === 4 && sameBytes(losslessWebp.pixels, translucent), "encodeRGBA -> webp is lossless");
const lossyWebp = sublime.encodeRGBA(side, side, translucent, "webp", { quality: 80 });
check(lossyWebp.status === "converted-with-loss" && lossyWebp.message.includes("lossy at quality 80"), `encodeRGBA -> webp at a quality: ${lossyWebp.status} ${lossyWebp.message}`);
check(pixelsOf(lossyWebp.bytes, "webp").pixels.every((value, at) => at % 4 !== 3 || value === translucent[at]), "a lossy webp keeps its alpha exactly");
const webpQuality = formats.find(f => f.id === "webp").write_options.find(option => option.name === "quality");
check(webpQuality && !("default" in webpQuality), `webp's quality has no default: ${JSON.stringify(webpQuality)}`);
const photo = sublime.encodeRGBA(side, side, translucent, "jpeg", { quality: 90 });
check(photo.status === "converted-with-loss" && photo.bytes[0] === 0xff && photo.bytes[1] === 0xd8 && photo.message.includes("lossy"), `encodeRGBA -> jpeg: ${photo.status} ${photo.message}`);
check(pixelsOf(photo.bytes, "jpeg").pixels[0] > 240, "encodeRGBA -> jpeg flattens transparency onto white");
// The same pixels as a PAM file are the same JPEG: nothing but the container differs.
const pamHeader = new TextEncoder().encode(`P7\nWIDTH ${side}\nHEIGHT ${side}\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n`);
const pamFile = new Uint8Array(pamHeader.length + translucent.length);
pamFile.set(pamHeader);
pamFile.set(translucent, pamHeader.length);
check(sameBytes(sublime.convert(pamFile, "pam", "jpeg", { quality: 90 }).bytes, photo.bytes), "encodeRGBA -> jpeg is the JPEG of the same pixels as a file");
// What is wrong is said, not thrown.
const short = sublime.encodeRGBA(side, side + 1, rgbaPixels, "png");
check(short.status === "failed" && short.message.includes("width times height") && short.bytes.length === 0, `encodeRGBA with too few pixels: ${short.status} ${short.message}`);
check(sublime.encodeRGBA(side, side, rgbaPixels, "nope").status === "unknown-format", "encodeRGBA to an unknown format");
const notAnImage = sublime.encodeRGBA(side, side, rgbaPixels, "csv");
check(notAnImage.status === "no-path" && notAnImage.message.includes("as csv"), `encodeRGBA to a format that is no image: ${notAnImage.status} ${notAnImage.message}`);
// The resize options apply to pixels in hand as they do to a file.
const smaller = sublime.encodeRGBA(side, side, rgbaPixels, "png", { width: 24 });
const smallerWidth = new DataView(smaller.bytes.buffer, smaller.bytes.byteOffset).getUint32(16);
const smallerHeight = new DataView(smaller.bytes.buffer, smaller.bytes.byteOffset).getUint32(20);
check(smaller.status === "converted-with-loss" && smallerWidth === 24 && smallerHeight === 24, `encodeRGBA at width 24: ${smaller.status} ${smallerWidth}x${smallerHeight} ${smaller.message}`);
check(smaller.losses.some(loss => String(loss.description ?? loss).includes("resized from 48x48 to 24x24")), `encodeRGBA reports the resize: ${JSON.stringify(smaller.losses)}`);
check(sublime.encodeRGBA(side, side, rgbaPixels, "png", { width: 24, scale: 0.5 }).status === "failed", "encodeRGBA refuses width and scale together");
const idle = sublime.encodeRGBA(side, side, rgbaPixels, "png", { quality: 50 });
check(idle.status === "converted" && idle.warnings.join() === "quality has no effect on pixels -> png", `encodeRGBA warns of an option the writer ignores: ${JSON.stringify(idle.warnings)}`);
check(sublime.encodeRGBA(side, side, rgbaPixels, "png", { effort: "turbo" }).status === "failed", "encodeRGBA refuses a bad option value");
let refusedType = "";
try { sublime.encodeRGBA(side, side, "pixels", "png"); } catch (error) { refusedType = error.constructor.name; }
check(refusedType === "TypeError", `encodeRGBA of something that holds no bytes throws a TypeError: ${refusedType}`);
// copy: false gives a view of the module's memory holding the same bytes.
const viewed = sublime.encodeRGBA(side, side, rgbaPixels, "png", { copy: false });
check(viewed.bytes.buffer === sublime.exports.memory.buffer && sameBytes(viewed.bytes, fromClamped.bytes), "copy: false returns the result where it lies");
check(fromClamped.bytes.buffer !== sublime.exports.memory.buffer, "by default the result is the caller's own copy");
const viewedConvert = sublime.convert(csv, "csv", "json", { copy: false });
check(viewedConvert.bytes.buffer === sublime.exports.memory.buffer && new TextDecoder().decode(viewedConvert.bytes) === new TextDecoder().decode(json.bytes), "convert takes copy: false too");
// convert takes whatever holds the bytes, as encodeRGBA does.
check(sublime.convert(csv.buffer.slice(csv.byteOffset, csv.byteOffset + csv.byteLength), "csv", "json").status === "converted", "convert takes an ArrayBuffer");
// effort: fast is a faster PNG of the same pixels (the smoke fixture's photograph).
const quickPng = sublime.convert(heic, "heic", "png", { effort: "fast" });
check(quickPng.status.startsWith("converted") && sameBytes(sublime.convert(quickPng.bytes, "png", "pam").bytes, sublime.convert(png.bytes, "png", "pam").bytes), "png at effort fast holds the same pixels");

// Media containers: streams copied between WebM, Matroska and Ogg.
const media = (name) => new Uint8Array(readFileSync(`tests/fixtures/containers/${name}`));
const startsWith = (bytes, text) => new TextDecoder("latin1").decode(bytes.slice(0, text.length)) === text;
const webm = media("vp8-opus.webm");
const asMkv = sublime.convert(webm, "webm", "mkv");
check(asMkv.status === "converted" && startsWith(asMkv.bytes, "\x1a\x45\xdf\xa3"), `webm -> mkv: ${asMkv.status} ${asMkv.message}`);
const asOpus = sublime.convert(webm, "webm", "opus", { noVideo: true });
check(asOpus.status === "converted-with-loss" && asOpus.losses.join() === "the video track (vp8) was left out" && startsWith(asOpus.bytes, "OggS"), `webm -> opus with noVideo: ${asOpus.status} ${asOpus.message}`);
const dropped = sublime.convert(webm, "webm", "opus");
check(dropped.status === "converted-with-loss" && dropped.error === null && dropped.losses.join() === "the video track (vp8) was left out", `webm -> opus says the video is left out: ${dropped.status} ${JSON.stringify(dropped.losses)}`);
const opusBack = sublime.convert(asOpus.bytes, "opus", "webm");
check(opusBack.status === "converted", `opus -> webm: ${opusBack.status} ${opusBack.message}`);
const cuesId = [0x1c, 0x53, 0xbb, 0x6b];
const count = (bytes, pattern) => {
  let found = 0;
  for (let at = 0; at + pattern.length <= bytes.length; at += 1) {
    if (pattern.every((byte, offset) => bytes[at + offset] === byte)) found += 1;
  }
  return found;
};
const live = media("live-vp8-opus.webm");
const indexed = sublime.convert(live, "webm", "webm");
check(indexed.status === "converted" && count(live, cuesId) === 0 && count(indexed.bytes, cuesId) === 2, `a recording gets its index: ${indexed.status} ${indexed.message}`);
const clip = sublime.convert(webm, "webm", "webm", { start: "0:01", end: 1.5, noAudio: true, stripMetadata: true });
check(clip.status === "converted-with-loss" && clip.losses.join("; ") === "the audio track (opus) was left out; tags and other metadata were removed; cut to the stretch from 1.000 s to 1.500 s" && clip.warnings.length === 0 && clip.bytes.length < webm.length / 2 && count(clip.bytes, [...new TextEncoder().encode("A title")]) === 0, `a cut, muted, stripped webm: ${clip.status} ${clip.message} ${clip.bytes.length}`);
check(sublime.convert(webm, "webm", "webm", { start: 2, end: 1 }).status === "failed", "end before start is refused");
check(sublime.convert(webm, "webm", "webm", { audioTrack: "sound" }).status === "failed", "a bad track is refused");
check(sublime.convert(webm, "webm", "webm", { audioTrack: 2 }).status === "failed", "an audio track the file does not have is refused");
check(sublime.convert(webm, "webm", "webm", { track: "audio" }).status === "failed", "the old track option is not known");
const oggFlac = sublime.convert(new Uint8Array(readFileSync("tests/fixtures/containers/cover.flac")), "flac", "ogg");
check(oggFlac.status === "converted" && startsWith(oggFlac.bytes, "OggS"), `flac -> ogg: ${oggFlac.status} ${oggFlac.message}`);
const transport = sublime.convert(new Uint8Array(readFileSync("tests/fixtures/ts/h264-aac.ts")), "ts", "mkv");
check(transport.status === "converted", `ts -> mkv: ${transport.status} ${transport.message}`);
const webmFormat = sublime.formats().find(format => format.id === "webm");
check(["no-audio", "no-video", "audio-track", "start", "end"].every(name => webmFormat.read_options.some(option => option.name === name)) && webmFormat.write_options.some(option => option.name === "strip-metadata"), "formats() lists the stream-copy options");

// The push muxer (`sublime-media.js`): encoded chunks in, a WebM out,
// whole or in pieces. The tracks come with the encoders' first chunks.
const opusHead = new Uint8Array([...new TextEncoder().encode("OpusHead"), 1, 2, 0x38, 1, 0x80, 0xbb, 0, 0, 0, 0, 0]);
// What an EncodedVideoChunk or EncodedAudioChunk offers.
const encoded = (type, timestamp, duration, bytes) => ({ type, timestamp, duration, byteLength: bytes.length, copyTo: (target) => target.set(bytes) });
const pushChunks = (muxer) => {
  // Video runs a second ahead of the audio, as encoders do; each
  // encoder's first chunk brings its stream's configuration.
  for (let frame = 0; frame < 60; frame += 1) {
    const chunk = encoded(frame % 30 === 0 ? "key" : "delta", frame * 33333, 33333, new Uint8Array(200).fill(frame));
    muxer.addVideoChunk(chunk, frame === 0 ? { decoderConfig: { codec: "vp09.00.10.08", codedWidth: 320, codedHeight: 240 } } : {});
    if (frame >= 30) {
      for (let packet = 0; packet < 2; packet += 1) {
        const time = ((frame - 30) * 2 + packet) * 20000;
        muxer.addAudioChunk(encoded("key", time, 20000, new Uint8Array([0xf8, 1, 2, 3])),
          time === 0 ? { decoderConfig: { codec: "opus", sampleRate: 48000, numberOfChannels: 2, description: opusHead } } : {});
      }
    }
  }
};
const whole = sublime.createMuxer("webm", { video: true, audio: true });
pushChunks(whole);
const finished = whole.finish();
check(finished.bytes.length === finished.size && finished.warnings.length === 0 && count(finished.bytes, cuesId) === 2, `the muxer returns the whole file: ${finished.size}`);
// The codec string's profile, level and depth, as WebM's list of VP9 features.
check(count(finished.bytes, [1, 1, 0, 2, 1, 10, 3, 1, 8, 4, 1, 1]) === 1, "the VP9 track states its profile, level and depth");
const pieces = [];
const streamed = sublime.createMuxer("webm", { video: true, audio: true, onData: (bytes, position) => pieces.push({ bytes: bytes.slice(), position }) });
pushChunks(streamed);
const tail = streamed.finish();
// In order to the end of the file, then back over its start.
const assembled = new Uint8Array(tail.size);
const patches = [];
let expectedPosition = 0;
for (const piece of pieces) {
  if (piece.position === expectedPosition) {
    assembled.set(piece.bytes, piece.position);
    expectedPosition += piece.bytes.length;
  } else {
    patches.push(piece);
  }
}
check(expectedPosition === tail.size && tail.bytes === null && pieces.length - patches.length >= 3, `the muxer hands out the file in order: ${pieces.length} pieces, ${expectedPosition} of ${tail.size}`);
const unpatched = sublime.convert(assembled, "webm", "mkv");
check(unpatched.status === "converted", `the file reads before its patches: ${unpatched.status} ${unpatched.message}`);
for (const { position, bytes } of patches) assembled.set(bytes, position);
check(patches.length === 3 && patches.every((patch) => patch.position < 200) && sameBytes(assembled, finished.bytes), `the pieces and the patches make the whole file: ${patches.length} patches`);
const reread = sublime.convert(finished.bytes, "webm", "opus", { noVideo: true });
check(reread.status === "converted-with-loss" && reread.losses.length === 1 && reread.bytes.length > 400, `the muxed file's audio comes back out: ${reread.status} ${reread.message}`);
// And the file a muxer wrote goes on into MP4, streams copied.
const muxedToMp4 = sublime.convert(finished.bytes, "webm", "mp4");
check(muxedToMp4.status.startsWith("converted") && startsWith(muxedToMp4.bytes.slice(4), "ftyp"), `the muxed WebM converts to MP4: ${muxedToMp4.status} ${muxedToMp4.message}`);
// An AV1 encoder gives no description: the track's av1C is made from
// the sequence header in its first key chunk.
const av1 = sublime.createMuxer("webm", { tracks: [{ codec: "av01.0.00M.08", codedWidth: 160, codedHeight: 120 }] });
av1.addChunk(0, new Uint8Array([0x12, 0x00, 0x0a, 0x0a, 0, 0, 0, 3, 180, 255, 113, 43, 228, 1, 0x32, 0x01, 0x80]), { type: "key", timestamp: 0, duration: 40000 });
check(count(av1.finish().bytes, [0x81, 0x00, 0x0c, 0x00, 0x0a, 0x0a, 0, 0, 0, 3, 180]) === 1, "an AV1 track gets its av1C from the stream");
// Matroska holds what WebM does not, with tags.
const avcC = new Uint8Array([1, 100, 0, 31, 0xff, 0xe1, 0, 4, 0x67, 0x64, 0, 31, 1, 0, 2, 0x68, 0xee]);
const matroska = sublime.createMuxer("mkv", {
  tracks: [{ codec: "avc1.64001f", codedWidth: 64, codedHeight: 48, description: avcC }, { codec: "mp4a.40.2", sampleRate: 48000, numberOfChannels: 2 }],
  tags: { title: "A pushed file" },
});
matroska.addChunk(0, new Uint8Array([0, 0, 0, 1, 0x65]), { type: "key", timestamp: 0, duration: 40000 });
matroska.addChunk(1, new Uint8Array([0x21, 0x10, 0x04]), { type: "key", timestamp: 0, duration: 21333 });
const pushedMkv = matroska.finish();
check(startsWith(pushedMkv.bytes, "\x1a\x45\xdf\xa3") && count(pushedMkv.bytes, [...new TextEncoder().encode("A pushed file")]) === 1 && count(pushedMkv.bytes, [...new TextEncoder().encode("V_MPEG4/ISO/AVC")]) === 1, "a Matroska file is pushed with H.264, AAC and a title");
let refusedMuxer = "";
try { sublime.createMuxer("webm", { tracks: [{ codec: "avc1.64001f", codedWidth: 16, codedHeight: 16, description: new Uint8Array(8) }] }); } catch (error) { refusedMuxer = error.message; }
check(refusedMuxer.includes("WebM does not hold"), `H.264 into WebM is refused: ${refusedMuxer}`);
let refusedLayout = "";
try { sublime.createMuxer("webm", { layout: "faststart" }); } catch (error) { refusedLayout = error.message; }
check(refusedLayout.includes("one layout"), `a layout for WebM is refused: ${refusedLayout}`);
let refusedLate = "";
try { whole.addChunk(0, new Uint8Array(1), { type: "key", timestamp: 0 }); } catch (error) { refusedLate = error.message; }
check(refusedLate.includes("finished"), `a chunk after finish is refused: ${refusedLate}`);

// Exif orientation (tests/fixtures/orientation): probeImage gives the size
// as displayed and as stored, and a conversion or resize writes the image
// upright, the shape a browser's <img> shows; WebP's EXIF orientation and
// a PNG's eXIf after the image data are not applied, as browsers do not.
const corner = (ppm) => {
  const header = new TextDecoder().decode(ppm.subarray(0, 20)).split(/\s+/);
  const width = Number(header[1]);
  const height = Number(header[2]);
  const pixels = ppm.subarray(ppm.length - width * height * 3);
  return { width, height, first: Array.from(pixels.subarray(0, 3)) };
};
// The stored top-left block of each orientation's displayed top-left:
// red, green, blue / yellow, cyan, magenta stored; Exif's eight turns.
const shownCorner = [null, [255, 0, 0], [0, 0, 255], [255, 0, 255], [255, 255, 0], [255, 0, 0], [255, 255, 0], [255, 0, 255], [0, 0, 255]];
for (let orientation = 1; orientation <= 8; orientation++) {
  const transposed = orientation >= 5;
  const [shownWidth, shownHeight] = transposed ? [32, 48] : [48, 32];
  const png = new Uint8Array(readFileSync(`tests/fixtures/orientation/orientation-${orientation}.png`));
  const info = sublime.probeImage(png, "png");
  check(
    info.format === "png" && info.width === shownWidth && info.height === shownHeight && info.storedWidth === 48 && info.storedHeight === 32 && info.orientation === orientation && info.color === "rgb",
    `probeImage of orientation ${orientation}: ${JSON.stringify(info)}`,
  );
  const upright = corner(sublime.convert(png, "png", "ppm").bytes);
  check(upright.width === shownWidth && upright.height === shownHeight && upright.first.join() === shownCorner[orientation].join(), `png ${orientation} -> ppm is upright: ${JSON.stringify(upright)}`);
  const resized = corner(sublime.convert(png, "png", "ppm", { width: shownWidth / 2 }).bytes);
  check(resized.width === shownWidth / 2 && resized.height === shownHeight / 2 && resized.first.join() === shownCorner[orientation].join(), `png ${orientation} resized is upright: ${JSON.stringify(resized)}`);
  const webp = new Uint8Array(readFileSync(`tests/fixtures/orientation/orientation-${orientation}.webp`));
  const webpInfo = sublime.probeImage(webp, "webp");
  check(webpInfo.width === 48 && webpInfo.height === 32 && webpInfo.orientation === null, `probeImage of webp ${orientation}: ${JSON.stringify(webpInfo)}`);
  const webpRows = corner(sublime.convert(webp, "webp", "ppm").bytes);
  check(webpRows.width === 48 && webpRows.first.join() === "255,0,0", `webp ${orientation} is not turned: ${JSON.stringify(webpRows)}`);
}
const late = sublime.probeImage(readFileSync("tests/fixtures/orientation/orientation-6-after-idat.png"), "png");
check(late.width === 48 && late.orientation === null, `eXIf after IDAT is not applied: ${JSON.stringify(late)}`);
const plainJpeg = sublime.probeImage(readFileSync("tests/fixtures/jpeg/edges-100x75-q75-420.jpg"), "jpeg");
check(plainJpeg.width === 100 && plainJpeg.height === 75 && plainJpeg.orientation === null, `probeImage of a jpeg: ${JSON.stringify(plainJpeg)}`);
let probeRefused = "";
try { sublime.probeImage(new Uint8Array([1, 2, 3]), "png"); } catch (error) { probeRefused = error.message; }
check(probeRefused.length > 0, `probeImage refuses a broken file: ${probeRefused}`);
let probeNotImage = "";
try { sublime.probeImage(new Uint8Array([1, 2, 3]), "csv"); } catch (error) { probeNotImage = error.message; }
check(probeNotImage.includes("not an image format"), `probeImage refuses a format that is not an image: ${probeNotImage}`);

// --- onProgress: a long encodeAudio or convert says how far it has come ---
{
  const seconds = 20;
  const long = Float32Array.from({ length: 44100 * seconds }, (_, frame) => 0.3 * Math.sin(2 * Math.PI * 440 * frame / 44100));
  const heard = [];
  const encoded = await sublime.encodeAudio(long, { sampleRate: 44100, channels: 1 }, "mp3", { onProgress: (fraction) => heard.push(fraction) });
  const rising = (list) => list.every((fraction, index) => index === 0 || fraction > list[index - 1]);
  check(encoded.status === "converted-with-loss" && !encoded.warnings.some((warning) => warning.includes("onProgress")), `encodeAudio with onProgress: ${encoded.status} ${JSON.stringify(encoded.warnings)}`);
  check(heard.length >= 20 && heard.length <= 101 && rising(heard) && heard[heard.length - 1] === 1 && heard[0] < 0.2, `encodeAudio's progress: ${heard.length} calls, ${heard.slice(0, 3)} ... ${heard.slice(-2)}`);
  const quiet = await sublime.encodeAudio(long, { sampleRate: 44100, channels: 1 }, "mp3");
  check(quiet.bytes.length === encoded.bytes.length, "onProgress changes nothing of what is written");
  // A conversion says how much of its input it has read: a minute of
  // stereo, read a slice at a time.
  const minute = Float32Array.from({ length: 44100 * 60 * 2 }, (_, index) => 0.3 * Math.sin(index / 7));
  const wav = (await sublime.encodeAudio(minute, { sampleRate: 44100, channels: 2 }, "wav")).bytes;
  const told = [];
  const converted = await sublime.convert(wav, "wav", "flac", { onProgress: (fraction) => told.push(fraction) });
  check(converted.status.startsWith("converted") && told.length >= 5 && rising(told) && told[told.length - 1] === 1, `convert's progress: ${converted.status}, ${told.length} calls, ${told.slice(-2)}`);
  // A callback that throws does not stop the work, and its error is
  // the caller's (thrown, or the promise rejected, once it is done).
  let thrown = null;
  try {
    await sublime.encodeAudio(long, { sampleRate: 44100, channels: 1 }, "wav", { onProgress: () => { throw new Error("from the page"); } });
  } catch (error) {
    thrown = error;
  }
  check(thrown === null || thrown.message === "from the page", `a throwing onProgress: ${thrown?.message}`);
  check((await sublime.convert(wav, "wav", "flac")).status.startsWith("converted"), "the module works on after a throwing onProgress");
}

if (failures.length) {
  console.error("smoke test failed:\n  " + failures.join("\n  "));
  process.exit(1);
}
console.log("smoke test passed");
