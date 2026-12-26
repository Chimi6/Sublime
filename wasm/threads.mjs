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

// probeImage: an eXIf orientation of 6 shows the 48 by 32 stored pixels 32 by 48.
const turnedPng = read("tests/fixtures/orientation/orientation-6.png");
const turnedInfo = await sublime.probeImage(turnedPng, "png");
check(turnedInfo.width === 32 && turnedInfo.height === 48 && turnedInfo.storedWidth === 48 && turnedInfo.storedHeight === 32 && turnedInfo.orientation === 6, `probeImage: ${JSON.stringify(turnedInfo)}`);
const turnedPpm = utf8((await sublime.convert(turnedPng, "png", "ppm", { width: 16 })).bytes.subarray(0, 12));
check(turnedPpm.startsWith("P6\n16 24"), `a turned png resizes upright: ${JSON.stringify(turnedPpm)}`);
let threadProbeRefused = "";
try { await sublime.probeImage(new Uint8Array([1, 2, 3]), "png"); } catch (error) { threadProbeRefused = error.message; }
check(threadProbeRefused.length > 0, `probeImage rejects a broken file: ${threadProbeRefused}`);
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

// Media containers and the push muxer, through the worker: chunks are
// added without waiting for one another and are written in order.
const webm = read("tests/fixtures/containers/vp8-opus.webm");
const audioOnly = await sublime.convert(webm, "webm", "opus", { noVideo: true });
check(audioOnly.status === "converted-with-loss" && audioOnly.losses.join() === "the video track (vp8) was left out" && utf8(audioOnly.bytes.slice(0, 4)) === "OggS", `webm -> opus: ${audioOnly.status} ${audioOnly.message}`);
const muted = await sublime.convert(webm, "webm", "mkv", { noAudio: true, stripMetadata: true, end: "0:01" });
check(muted.status === "converted-with-loss" && muted.losses.join("; ") === "the audio track (opus) was left out; tags and other metadata were removed; cut to the stretch from 0.000 s to 1.000 s" && muted.bytes.length < webm.length, `webm -> mkv, muted and cut: ${muted.status} ${muted.message}`);
const muxer = sublime.createMuxer("webm", { tracks: [{ codec: "vp8", codedWidth: 64, codedHeight: 48 }, { codec: "opus", sampleRate: 48000, numberOfChannels: 1 }] });
const adding = [];
for (let frame = 0; frame < 50; frame += 1) {
  adding.push(muxer.addChunk(0, new Uint8Array(300).fill(frame), { type: frame % 25 === 0 ? "key" : "delta", timestamp: frame * 40000, duration: 40000 }));
  adding.push(muxer.addChunk(1, new Uint8Array([0xf8, 9, 9]), { type: "key", timestamp: frame * 40000, duration: 20000 }));
  adding.push(muxer.addChunk(1, new Uint8Array([0xf8, 7, 7]), { type: "key", timestamp: frame * 40000 + 20000, duration: 20000 }));
}
const muxed = await muxer.finish();
await Promise.all(adding);
check(muxed.bytes.length === muxed.size && muxed.size > 15000, `the muxer in the worker returns the file: ${muxed.size}`);
const remuxed = await sublime.convert(muxed.bytes, "webm", "opus", { noVideo: true });
check(remuxed.status === "converted-with-loss" && remuxed.losses.join() === "the video track (vp8) was left out" && remuxed.bytes.length > 300, `the muxed file reads back: ${remuxed.status} ${remuxed.message}`);
const refusedTrack = await sublime.createMuxer("webm", { tracks: [{ codec: "flac", sampleRate: 44100, numberOfChannels: 2 }] })
  .finish().then(() => "", (error) => error.message);
check(refusedTrack.includes("description"), `a track that lacks its configuration is refused: ${refusedTrack}`);
const back = await sublime.convert(again.bytes, "heic", "png");
check(back.status.startsWith("converted") && back.bytes[1] === 0x50, `heic -> png of our own file: ${back.status} ${back.message}`);
check(await sublime.peakThreads() > 1, `the conversions ran on threads: ${await sublime.peakThreads()} at once`);

// Pixels in hand: encodeRGBA and encodeRGB, from each kind of holder.
const [wide, high] = [96, 64];
const rgba = new Uint8ClampedArray(wide * high * 4);
for (let pixel = 0; pixel < wide * high; pixel += 1) {
  rgba.set([pixel % wide * 2, Math.floor(pixel / wide) * 3, (pixel * 7) & 255, 255], pixel * 4);
}
const rgb = new Uint8Array(wide * high * 3);
for (let pixel = 0; pixel < wide * high; pixel += 1) {
  rgb.set(rgba.subarray(pixel * 4, pixel * 4 + 3), pixel * 3);
}
const sameBytes = (one, other) => one.length === other.length && one.every((byte, index) => byte === other[index]);
const drawn = await sublime.encodeRGBA(wide, high, rgba, "png");
check(drawn.status === "converted" && drawn.bytes[1] === 0x50 && drawn.bytes[19] === wide && drawn.bytes[23] === high && drawn.crashed === false, `encodeRGBA -> png: ${drawn.status} ${drawn.message}`);
const back4 = await sublime.convert(drawn.bytes, "png", "pam");
check(sameBytes(back4.bytes.subarray(back4.bytes.length - rgb.length), rgb), "encodeRGBA -> png holds the pixels given (opaque, so written without alpha)");
check(sameBytes((await sublime.encodeRGB(wide, high, rgb, "png")).bytes, drawn.bytes), "encodeRGB of the same pixels writes the same PNG");
check(sameBytes((await sublime.encodeRGBA(wide, high, rgba.buffer, "png")).bytes, drawn.bytes), "encodeRGBA takes an ArrayBuffer");
check(sameBytes((await sublime.encodeRGBA(wide, high, new DataView(rgba.buffer), "png")).bytes, drawn.bytes), "encodeRGBA takes a DataView");
check(sameBytes((await sublime.encodeRGBA(wide, high, new Uint32Array(rgba.buffer), "png")).bytes, drawn.bytes), "encodeRGBA takes any typed array");
const padded = new Uint8Array(rgba.length + 10);
padded.set(rgba, 5);
check(sameBytes((await sublime.encodeRGBA(wide, high, padded.subarray(5, 5 + rgba.length), "png")).bytes, drawn.bytes), "encodeRGBA takes a part of a larger buffer");
const photo = await sublime.encodeRGBA(wide, high, rgba, "jpeg", { quality: 80 });
check(photo.status === "converted-with-loss" && photo.bytes[0] === 0xff && photo.bytes[1] === 0xd8 && photo.message.includes("lossy"), `encodeRGBA -> jpeg: ${photo.status} ${photo.message}`);
const resized = await sublime.encodeRGBA(wide, high, rgba, "png", { width: 24 });
check(resized.status.startsWith("converted") && resized.bytes[19] === 24 && resized.bytes[23] === 16, `encodeRGBA at width 24: ${resized.status} ${resized.message}`);
const short = await sublime.encodeRGBA(wide, high, rgba.subarray(4), "png");
check(short.status === "failed" && short.bytes.length === 0, `pixels of the wrong length fail: ${short.status} ${short.message}`);
check((await sublime.encodeRGBA(wide, high, rgba, "csv")).status === "no-path", "pixels into a format that is not an image: no-path");
check(await sublime.encodeRGBA(wide, high, "pixels", "png").then(() => false, (error) => error instanceof TypeError), "encodeRGBA rejects what holds no bytes");
// `copy: false` is Sublime's; here the result is a copy all the same.
const kept = await sublime.encodeRGBA(wide, high, rgba, "png", { copy: false });
const keptToo = await sublime.convert(drawn.bytes, "png", "pam", { copy: false });
check(kept.status === "converted" && sameBytes(kept.bytes, drawn.bytes) && kept.warnings.length === 0 && !(kept.bytes.buffer instanceof SharedArrayBuffer) && kept.bytes.byteLength === kept.bytes.buffer.byteLength, "copy: false still gives encodeRGBA's caller a copy");
check(keptToo.status.startsWith("converted") && sameBytes(keptToo.bytes, back4.bytes) && !(keptToo.bytes.buffer instanceof SharedArrayBuffer), "copy: false still gives convert's caller a copy");
check((await sublime.convert(drawn.bytes.buffer, "png", "pam")).bytes.length === back4.bytes.length, "convert takes an ArrayBuffer");

// Samples in hand: encodeAudio, in each form the samples come in. (The
// form is a number the loader sends beside the call's name: 1.3.0 sent it
// under the name's own key, and every call failed.)
const tone = (frames, hertz) => Float32Array.from({ length: frames }, (_, frame) => 0.4 * Math.sin(2 * Math.PI * hertz * frame / 44100));
const [toneLeft, toneRight] = [tone(22050, 440), tone(22050, 660)];
const toneFrames = Float32Array.from({ length: 44100 }, (_, index) => (index % 2 ? toneRight : toneLeft)[index >> 1]);
const toneFrames16 = Int16Array.from(toneFrames, (sample) => Math.round(sample * 32767));
const tonePlanar = new Float32Array(44100);
tonePlanar.set(toneLeft);
tonePlanar.set(toneRight, 22050);
const sung = await sublime.encodeAudio([toneLeft, toneRight], { sampleRate: 44100 }, "mp3", { quality: 80 });
check(sung.status === "converted-with-loss" && sung.crashed === false && sung.bytes[0] === 0xff && sung.bytes.length > 2000, `encodeAudio -> mp3: ${sung.status} ${sung.message}`);
check(sameBytes((await sublime.encodeAudio(toneFrames, { sampleRate: 44100, channels: 2 }, "mp3", { quality: 80 })).bytes, sung.bytes), "encodeAudio takes float frames");
check(sameBytes((await sublime.encodeAudio(tonePlanar, { sampleRate: 44100, channels: 2, planar: true }, "mp3", { quality: 80 })).bytes, sung.bytes), "encodeAudio takes a channel after another");
const toneBuffer = { sampleRate: 44100, numberOfChannels: 2, getChannelData: (channel) => [toneLeft, toneRight][channel] };
check(sameBytes((await sublime.encodeAudio(toneBuffer, null, "mp3", { quality: 80 })).bytes, sung.bytes), "encodeAudio takes an AudioBuffer");
const sung16 = await sublime.encodeAudio(toneFrames16, { sampleRate: 44100, channels: 2 }, "mp3", { quality: 80 });
// Rounded to 16 bits the tones have a noise of their own, which moves a
// frame here and there to the next bitrate: as long, and about as large.
const [sungBack, sungBack16] = [await sublime.convert(sung.bytes, "mp3", "wav"), await sublime.convert(sung16.bytes, "mp3", "wav")];
check(sung16.status === "converted-with-loss" && sungBack16.bytes.length === sungBack.bytes.length && Math.abs(sung16.bytes.length / sung.bytes.length - 1) < 0.1, `encodeAudio takes 16-bit frames: ${sung16.status} ${sung16.message} (${sung16.bytes.length} bytes, ${sung.bytes.length} of floats)`);
const lossless = await sublime.encodeAudio(toneFrames16, { sampleRate: 44100, channels: 2 }, "flac");
check(lossless.status === "converted" && utf8(lossless.bytes.subarray(0, 4)) === "fLaC", `encodeAudio -> flac: ${lossless.status} ${lossless.message}`);
const losslessBack = await sublime.convert(lossless.bytes, "flac", "wav");
check(losslessBack.status === "converted" && sameBytes(new Uint8Array(toneFrames16.buffer), losslessBack.bytes.subarray(losslessBack.bytes.length - toneFrames16.byteLength)), "encodeAudio -> flac holds the samples given");
check((await sublime.encodeAudio(toneFrames16, { sampleRate: 96000, channels: 2 }, "mp3")).status === "failed", "encodeAudio refuses a rate MP3 does not have");
const aacM4a = await sublime.encodeAudio([toneLeft, toneRight], { sampleRate: 44100 }, "m4a", { quality: 80 });
check(aacM4a.status === "converted-with-loss" && utf8(aacM4a.bytes.subarray(4, 8)) === "ftyp", `encodeAudio -> m4a: ${aacM4a.status} ${aacM4a.message}`);
check(sameBytes((await sublime.encodeAudio(toneBuffer, null, "m4a", { quality: 80 })).bytes, aacM4a.bytes), "encodeAudio -> m4a takes an AudioBuffer");
const aacBack = await sublime.convert(aacM4a.bytes, "m4a", "wav");
check(aacBack.status.startsWith("converted") && aacBack.bytes.length === 44 + toneFrames16.byteLength, `encodeAudio -> m4a decodes as long as it went in: ${aacBack.bytes.length}`);
const adts = await sublime.encodeAudio(toneFrames16, { sampleRate: 44100, channels: 2 }, "aac", { bitrate: 128 });
check(adts.status === "converted-with-loss" && adts.bytes[0] === 0xff, `encodeAudio -> aac: ${adts.status} ${adts.message}`);
check((await sublime.encodeAudio(toneFrames16, { sampleRate: 44000, channels: 2 }, "m4a")).status === "failed", "encodeAudio refuses a rate AAC does not have");
check((await sublime.encodeAudio(toneFrames16, { sampleRate: 44100, channels: 2 }, "png")).status === "no-path", "encodeAudio refuses an image format");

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
  } else if (ended !== expect && expect !== "any") {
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

sublime.close();

// --- The fallback: no shared memory (a page that is not cross-origin isolated) ---
// (`sublime2`: a threaded one kept for comparison, loaded while threads are still to be had.)

const sublime2 = await SublimeThreads.load(read(threadedPath), { threads: 2 });
globalThis.crossOriginIsolated = false;
check(!SublimeThreads.supported(), "threads are not supported without isolation");
for (const [path, name] of [[fastPath, "sublime-fast.wasm"], [smallPath, "sublime.wasm"]]) {
  // Bytes carry no name; a URL would give `module` the file's.
  const single = await SublimeThreads.load(read(threadedPath), { fallback: [read(path)] });
  check(!single.threaded && single.threads === 1 && single.workers === 1, `${name} as the fallback runs on one worker`);
  const same = await single.convert(heic, "heic", "jpeg");
  check(same.status.startsWith("converted") && same.bytes.length === jpeg.bytes.length && same.bytes.every((byte, index) => byte === jpeg.bytes[index]), `${name} as the fallback converts heic -> jpeg to the same bytes`);
  check((await single.formats()).length === formats.length, `${name} as the fallback lists the formats`);
  const viaMessage = await single.encodeRGBA(wide, high, padded.subarray(5, 5 + rgba.length), "png", { copy: false });
  check(viaMessage.status === "converted" && sameBytes(viaMessage.bytes, drawn.bytes), `${name} as the fallback encodes pixels to the same PNG`);
  check(sameBytes((await single.encodeRGB(wide, high, rgb, "jpeg", { quality: 80 })).bytes, (await sublime2.encodeRGB(wide, high, rgb, "jpeg", { quality: 80 })).bytes), `${name} as the fallback encodes RGB to the same JPEG`);
  const viaMessageAudio = await single.encodeAudio([toneLeft, toneRight], { sampleRate: 44100 }, "mp3", { quality: 80 });
  check(viaMessageAudio.status === "converted-with-loss" && sameBytes(viaMessageAudio.bytes, sung.bytes), `${name} as the fallback encodes samples to the same MP3: ${viaMessageAudio.status} ${viaMessageAudio.message}`);
  check(sameBytes((await single.encodeAudio(toneFrames16, { sampleRate: 44100, channels: 2 }, "flac")).bytes, lossless.bytes), `${name} as the fallback encodes samples to the same FLAC`);
  const fallbackHeard = [];
  await single.encodeAudio(toneFrames16, { sampleRate: 44100, channels: 2 }, "mp3", { onProgress: (fraction) => fallbackHeard.push(fraction) });
  check(fallbackHeard.length > 0 && fallbackHeard[fallbackHeard.length - 1] === 1, `${name} as the fallback says its progress: ${fallbackHeard}`);
  const trapped = await single.crash("converter");
  check(trapped.length > 0 && (await single.convert(csv, "csv", "json")).status === "converted", `${name} as the fallback recovers from a trap`);
  single.close();
}
const none = await SublimeThreads.load(read(threadedPath), { fallback: false }).then(() => "", (error) => error.message);
check(none.includes("Cross-Origin-Embedder-Policy"), `without a fallback, load says which headers are missing: ${none}`);
delete globalThis.crossOriginIsolated;
sublime2.close();

if (failures.length) {
  console.error("threads test failed:\n  " + failures.join("\n  "));
  process.exit(1);
}
console.log(`sublime-threads.wasm: ${readFileSync(threadedPath).length} bytes; smoke, hostile inputs, crashes and the fallback passed`);
