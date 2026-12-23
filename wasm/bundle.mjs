// Tests a bundle: a module built with some format families only
// (`--features images,heic`). It lists those families' formats and no
// others, says "not in this build" of the rest, converts a sample of each
// family it has, and ends the hostile corpus's cases it can read cleanly.
// Given the bundle's fast build, both must write the same bytes; given its
// threaded build and the full threaded module, the threaded bundle runs
// the same cases and the hostile ones through the threaded loader, and all
// of them must write what the small bundle wrote. A bundle with the media
// family has the video and audio containers: `createMuxer`, `remux` and
// `probe`, in every build of it, and with media alone no audio codec (a
// WAV is not in that build, and a FLAC file is copied, never decoded) but
// the streaming AAC encoder, whose packets must be the full module's. A
// bundle without it has none of the media calls and never asks for
// `sublime-media.js`: its loaders are run from a directory without that
// file. Run from the repository root:
//   node wasm/bundle.mjs <families> <module.wasm> [<fast.wasm>|-]
//     [--threads <bundle-threads.wasm> <sublime-threads.wasm>]
// with <families> comma separated (`images,heic`).
//
//   node wasm/bundle.mjs --manifest <bundles.json>
// checks bundles.json against the loaders instead: each entry's `files`
// must be its loader and every script the loader imports or starts
// (read from their source, `import ... from`, `import()` and
// `new URL(..., import.meta.url)`, followed through what they import),
// but those it imports only for a module with the media or audio
// family when the module has not, and nothing else; and a threaded
// module's `fallback` must be on the list.
import { copyFileSync, mkdirSync, readFileSync, rmSync } from "node:fs";
import { CARRIES, FAMILIES, familiesOf } from "./families.mjs";

if (process.argv[2] === "--manifest") {
  const { bundles } = JSON.parse(readFileSync(process.argv[3], "utf8"));
  const failures = [];
  const check = (condition, what) => { if (!condition) failures.push(what); };
  /** The scripts beside it that `name` imports or starts, by name. */
  const importsOf = (name) => {
    const source = readFileSync(new URL(name, import.meta.url), "utf8");
    const patterns = [
      /\bimport\s[^;]*?\bfrom\s*["']\.\/([^"']+)["']/g,
      /\bimport\s*\(\s*["']\.\/([^"']+)["']\s*\)/g,
      /\bnew URL\(\s*["']\.\/([^"']+\.m?js)["']\s*,\s*import\.meta\.url\s*\)/g,
    ];
    return new Set(patterns.flatMap((pattern) => [...source.matchAll(pattern)].map((match) => match[1])));
  };
  /** `name` and everything it brings in, followed through. */
  const reached = (name) => {
    const all = new Set([name]);
    for (const script of all) {
      for (const imported of importsOf(script)) all.add(imported);
    }
    return all;
  };
  // What a loader imports only for a module that has these calls.
  const onlyFor = {
    "sublime-media.js": (bundle) => bundle.media,
    "sublime-trace.js": (bundle) => bundle.tracing,
    "sublime-pdf.js": (bundle) => bundle.pages,
    "sublime-decode.js": (bundle) => bundle.decodeAudio || bundle.audioEncoders.length > 0,
    "sublime-animation.js": (bundle) => bundle.animation,
  };
  const listedFiles = new Set(bundles.map((bundle) => bundle.file));
  for (const bundle of bundles) {
    const wanted = [...reached(bundle.loader)].filter((script) => !onlyFor[script] || onlyFor[script](bundle));
    const files = bundle.files ?? [];
    check(files[0] === bundle.loader, `${bundle.file}: files start with ${files[0]}, not its loader ${bundle.loader}`);
    for (const script of wanted) check(files.includes(script), `${bundle.file}: ${bundle.loader} brings in ${script}, which files leaves out`);
    for (const script of files) check(wanted.includes(script), `${bundle.file}: files lists ${script}, which ${bundle.loader} does not bring in`);
    // `createAudioEncoder` comes with the audio or the media family.
    const encodes = bundle.families.some((family) => family === "audio" || family === "media") ? "aac" : "";
    check((bundle.audioEncoders ?? []).join() === encodes, `${bundle.file}: audioEncoders is ${JSON.stringify(bundle.audioEncoders)}`);
    check(new Set(files).size === files.length, `${bundle.file}: files lists one twice`);
    if (bundle.variant === "threads") {
      check(Array.isArray(bundle.fallback) && bundle.fallback.length > 0, `${bundle.file}: no fallback`);
      for (const name of bundle.fallback ?? []) check(listedFiles.has(name), `${bundle.file}: falls back to ${name}, which is not in bundles.json`);
    }
  }
  // The decoding and the media code are each imported by both loaders.
  for (const loader of ["sublime.js", "sublime-threads.js"]) {
    for (const script of Object.keys(onlyFor)) check(reached(loader).has(script), `${loader} no longer imports ${script}: the test is out of date`);
  }
  if (failures.length) {
    console.error(`bundles.json: ${failures.length} failure(s)\n  ` + failures.join("\n  "));
    process.exit(1);
  }
  console.log(`bundles.json: the files of ${bundles.length} modules are what their loaders import; passed`);
  process.exit(0);
}

const args = process.argv.slice(2);
const threadsAt = args.indexOf("--threads");
const [threadedPath, fullThreadedPath] = threadsAt >= 0 ? args.slice(threadsAt + 1, threadsAt + 3) : [];
const [familyList, smallPath, fastArgument] = threadsAt >= 0 ? args.slice(0, threadsAt) : args;
const fastPath = fastArgument && fastArgument !== "-" ? fastArgument : null;
const families = familiesOf(familyList.split(","));
for (const family of families) {
  if (!FAMILIES[family]) throw new Error(`no family ${family}`);
}
const has = (...needed) => needed.every((family) => families.includes(family));
// The loaders: these, or for a bundle without media, copies of them with
// no `sublime-media.js` beside them, which a page with that bundle would
// not ship.
let loaders = new URL("./", import.meta.url);
if (!has("media")) {
  loaders = new URL("./target/bundles-build/without-media/", import.meta.url);
  rmSync(loaders, { recursive: true, force: true });
  mkdirSync(loaders, { recursive: true });
  // The animation family ships `sublime-animation.js`.
  const animation = has("animation") ? ["sublime-animation.js"] : [];
  const pages = has("pdf-render") ? ["sublime-pdf.js"] : [];
  for (const name of ["sublime.js", "sublime-threads.js", "sublime-threads-worker.js", ...animation, ...pages]) {
    copyFileSync(new URL(name, import.meta.url), new URL(name, loaders));
  }
  // Its loaders do ask for this one, and only with the svg family.
  if (has("svg")) {
    copyFileSync(new URL("sublime-trace.js", import.meta.url), new URL("sublime-trace.js", loaders));
  }
}
const { Sublime } = await import(new URL("sublime.js", loaders));
const small = await Sublime.load(readFileSync(smallPath));
const fast = fastPath ? await Sublime.load(readFileSync(fastPath)) : null;
const failures = [];
const check = (condition, what) => { if (!condition) failures.push(what); };
const read = (path) => new Uint8Array(readFileSync(`tests/fixtures/${path}`));
const encode = (text) => new TextEncoder().encode(text);
const decode = (bytes) => new TextDecoder().decode(bytes);
const same = (one, other) => one.length === other.length && one.every((byte, index) => byte === other[index]);

// What it lists: formats of the families named only, some of each.
const listed = small.formats().map((format) => format.id);
const inFamilies = new Set(families.flatMap((family) => [...FAMILIES[family], ...(CARRIES[family] ?? [])]));
for (const id of listed) check(inFamilies.has(id), `lists ${id}, of a family left out`);
for (const family of families.filter((name) => FAMILIES[name].length)) {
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

// Pixels in hand: written where images are in, refused as not in this build where not.
const [wide, high] = [24, 16];
const rgba = new Uint8Array(wide * high * 4).map((_, index) => (index * 37) & 255);
const drawn = small.encodeRGBA(wide, high, rgba, "png");
if (has("images")) {
  check(drawn.status.startsWith("converted") && drawn.bytes[1] === 0x50, `encodeRGBA -> png: ${drawn.status} ${drawn.message}`);
} else {
  check(drawn.status === "unknown-format" && drawn.message.includes("is not in this build"), `encodeRGBA without images: ${drawn.status} ${drawn.message}`);
}

// Samples in hand: the same, by the audio family.
const tone = Int16Array.from({ length: 4410 }, (_, index) => Math.round(8000 * Math.sin(index / 11)));
const sung = small.encodeAudio(tone, { sampleRate: 44100, channels: 1 }, "mp3");
if (has("audio")) {
  check(sung.status.startsWith("converted") && sung.bytes[0] === 0xFF, `encodeAudio -> mp3: ${sung.status} ${sung.message}`);
} else {
  check(sung.status === "unknown-format" && sung.message.includes("is not in this build"), `encodeAudio without audio: ${sung.status} ${sung.message}`);
}
// AAC: ADTS with the audio family, M4A with media too.
const sungAac = small.encodeAudio(tone, { sampleRate: 44100, channels: 1 }, "aac", { bitrate: 64 });
if (has("audio")) {
  check(sungAac.status === "converted-with-loss" && sungAac.bytes[0] === 0xFF && (sungAac.bytes[1] & 0xF6) === 0xF0, `encodeAudio -> aac: ${sungAac.status} ${sungAac.message}`);
}
const sungM4a = small.encodeAudio(tone, { sampleRate: 44100, channels: 1 }, "m4a");
if (has("audio") && has("media")) {
  check(sungM4a.status === "converted-with-loss" && decode(sungM4a.bytes.slice(4, 8)) === "ftyp", `encodeAudio -> m4a: ${sungM4a.status} ${sungM4a.message}`);
} else if (!has("media")) {
  check(sungM4a.status === "unknown-format" && sungM4a.message.includes("is not in this build"), `encodeAudio -> m4a without media: ${sungM4a.status} ${sungM4a.message}`);
}

// A sample of each family, kept to run again on the other builds.
const cases = [];
const convert = (name, bytes, from, to, options = {}) => {
  const result = small.convert(bytes, from, to, options);
  if (!result.status.startsWith("converted")) {
    failures.push(`${name} ${from} -> ${to}: ${result.status} ${result.message}`);
    return result.bytes;
  }
  cases.push({ name, bytes, from, to, options, expected: result.bytes, status: result.status });
  if (fast) {
    const other = fast.convert(bytes, from, to, options);
    check(other.status === result.status && same(other.bytes, result.bytes), `${name} ${from} -> ${to}: the small and fast builds differ`);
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
  convert("edges", read("jpeg/edges-100x75-q100-444.jpg"), "jpeg", "png", { width: 50 });
}
if (has("images")) {
  // A GIF opens as its first frame wherever images do, and says what it
  // leaves out; its frames, and writing one, are the animation family's.
  const gif = read("animation/keep.gif");
  convert("keep", gif, "gif", "png");
  const { losses } = small.convert(gif, "gif", "png");
  check(losses.some((loss) => loss.includes("5 more are dropped")), `gif -> png says what it drops: ${losses}`);
  let refused = "";
  try {
    small.openAnimation(gif).close();
  } catch (error) {
    refused = error.message;
  }
  const written = small.convert(read("png/basn6a08.png"), "png", "gif");
  if (has("animation")) {
    check(refused === "", `openAnimation: ${refused}`);
    const apng = convert("keep", gif, "gif", "apng");
    check(decode(apng).includes("acTL"), "gif -> apng is animated");
    convert("keep", apng, "apng", "gif");
    convert("keep", gif, "gif", "webp");
  } else {
    check(refused.includes("animation family"), `openAnimation without the family: ${refused}`);
    check(written.status === "no-path" && written.message.includes("animation family"), `png -> gif without the family: ${written.status} ${written.message}`);
  }
}
if (has("heic")) {
  const heic = read("heic/apple-photo.heic");
  const png = convert("apple-photo", heic, "heic", "png");
  convert("apple-photo", heic, "heic", "jpeg");
  const again = convert("apple-photo", png, "png", "heic", { quality: 60, effort: "fast" });
  check(decode(again.slice(4, 12)) === "ftypheic", "png -> heic is a HEIC");
}
if (has("svg")) {
  const drawing = encode('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 10"><circle cx="5" cy="5" r="4" fill="#f00"/></svg>');
  const png = convert("circle", drawing, "svg", "png", { width: 200 });
  const width = new DataView(png.buffer, png.byteOffset).getUint32(16);
  check(width === 200, `svg -> png at 200 wide is ${width} wide`);
  convert("circle", drawing, "svg", "webp", { scale: 3 });
  convert("circle", drawing, "svg", "ico");
  const traced = decode(convert("circle", png, "png", "svg", { colors: 2 }));
  check(traced.startsWith("<svg") && traced.includes('fill="#f00"'), `png -> svg: ${traced.slice(0, 200)}`);
}
if (has("pdf-render")) {
  const page = read("pdf/render/jbig2-text.pdf");
  const png = convert("jbig2-text", page, "pdf", "png", { dpi: 144 });
  const width = new DataView(png.buffer, png.byteOffset).getUint32(16);
  check(width === 122, `a page 61 points wide at 144 dots an inch is ${width} wide`);
  const open = await small.openPdf(page);
  const drawn = await open.render(1, { width: 61 });
  check(drawn.data.length === 61 * 47 * 4 && drawn.losses.length === 0, `openPdf draws a page: ${drawn.losses}`);
  await open.close();
} else {
  let refused = null;
  await small.openPdf(new Uint8Array(4)).catch((error) => { refused = error.message; });
  check(refused?.includes("pdf-render"), `openPdf names the family it comes with: ${refused}`);
}
if (has("images", "pdf")) {
  const pdf = convert("basn6a08", read("png/basn6a08.png"), "png", "pdf");
  check(decode(pdf.slice(0, 5)) === "%PDF-", "png -> pdf is a PDF");
  convert("basn6a08", pdf, "pdf", "png");
}
if (has("audio")) {
  const wave = read("wav/pcm16-stereo.wav");
  for (const effort of ["fast", "balanced", "max"]) {
    const flac = convert("pcm16-stereo", wave, "wav", "flac", { effort });
    check(decode(flac.slice(0, 4)) === "fLaC", `wav -> flac (${effort}) is a FLAC`);
    check(same(convert("pcm16-stereo", flac, "flac", "wav"), wave), `flac -> wav (${effort}) gives the WAV back`);
  }
  convert("pcm16-stereo", wave, "wav", "aiff");
  const mp3 = convert("pcm16-stereo", wave, "wav", "mp3", { quality: 80 });
  check(mp3[0] === 0xFF || decode(mp3.slice(0, 3)) === "ID3", "wav -> mp3 is an MP3");
  check(convert("pcm16-stereo", mp3, "mp3", "wav").length === wave.length, "mp3 -> wav is as long as the WAV");
  const adts = convert("pcm16-stereo", wave, "wav", "aac", { bitrate: 128 });
  check(adts[0] === 0xFF && (adts[1] & 0xF6) === 0xF0, "wav -> aac is an ADTS stream");
  if (has("media")) {
    const m4a = convert("pcm16-stereo", wave, "wav", "m4a", { quality: 80 });
    check(decode(m4a.slice(4, 8)) === "ftyp", "wav -> m4a is an M4A file");
    check(convert("pcm16-stereo", m4a, "m4a", "wav").length === wave.length, "m4a -> wav is as long as the WAV");
  }
}
// The containers come with media: a copy of each kind, and the media
// calls, which each build of the bundle must have and no other bundle may.
const MEDIA_EXPORTS = [
  "file_begin", "file_feed", "file_end", "file_plan", "file_stream", "file_info", "aux_ptr", "aux_len",
  "mux_open", "mux_track", "mux_takes_sizes", "mux_chunk", "mux_finish", "mux_close",
  "mux_description", "mux_use", "mux_cover", "video_config", "video_description",
];
// The decoder's exports, in a build with the audio family and in no
// other; the loaders import `sublime-decode.js` for a module with
// `decode_open`.
const DECODE_EXPORTS = [
  "decode_open", "decode_feed", "decode_advance", "decode_need_offset", "decode_need_length",
  "decode_chunk_frames", "decode_chunk_at", "decode_chunk_ptr", "decode_read", "decode_held", "decode_close",
];
// The streaming AAC encoder's exports, in a build with the audio or the
// media family.
const ENCODER_EXPORTS = ["aac_open", "aac_encode", "aac_finish", "aac_close"];
const exported = (path) => WebAssembly.Module.exports(new WebAssembly.Module(readFileSync(path))).map((entry) => entry.name);
const refusal = async (run) => {
  try {
    await run();
    return "";
  } catch (error) {
    return error.message;
  }
};
/** `createMuxer`, `remux` and `probe` on a module: all there with media, all refused without. */
const media = async (module, what) => {
  if (!has("media")) {
    const muxer = await refusal(() => module.createMuxer("mp4", { audio: true }));
    check(muxer.includes("not in this build"), `${what}: createMuxer without media: ${muxer}`);
    const probed = await refusal(() => module.probe(new Blob([new Uint8Array(64)])));
    check(probed.includes("not in this build"), `${what}: probe without media: ${probed}`);
    const copied = await module.remux(new Blob([new Uint8Array(64)]), "mp4", "mov");
    check(copied.status === "unknown-format" && copied.message.includes("not in this build") && copied.blob === null, `${what}: remux without media: ${copied.status} ${copied.message}`);
    return;
  }
  const clip = read("mp4/h264-aac.mp4");
  const info = await module.probe(new Blob([clip]));
  check(info.tracks.length === 2 && info.tracks[0].codec === "h264" && info.tracks[1].codec === "aac" && info.tracks[1].samples === 23, `${what}: probe: ${JSON.stringify(info)}`);
  const inMatroska = await module.probe(new Blob([read("containers/h264-aac-srt.mkv")]));
  check(inMatroska.brand === "matroska" && inMatroska.tracks.length === 3, `${what}: probe of a Matroska file: ${JSON.stringify(inMatroska)}`);
  const whole = await module.convert(clip, "mp4", "mov");
  const planned = await module.remux(new Blob([clip]), "mp4", "mov");
  check(planned.status === whole.status && planned.blob !== null, `${what}: remux: ${planned.status} ${planned.message}`);
  if (planned.blob) {
    check(same(new Uint8Array(await planned.blob.arrayBuffer()), whole.bytes), `${what}: remux writes what convert does`);
  }
  // A file without an index, read through: as a Blob of pieces, and from
  // behind `read` by a second pass.
  const recording = read("containers/vp8-opus.webm");
  const wholeRecording = await module.convert(recording, "webm", "mp4");
  const through = await module.remux(new Blob([recording]), "webm", "mp4", { sliceBytes: 1 });
  check(through.status === wholeRecording.status && through.blob !== null, `${what}: remux of a WebM file: ${through.status} ${through.message}`);
  if (through.blob) {
    check(same(new Uint8Array(await through.blob.arrayBuffer()), wholeRecording.bytes), `${what}: remux of a WebM file writes what convert does`);
  }
  const behind = await module.remux({ size: recording.length, read: (offset, length) => recording.subarray(offset, offset + length) }, "webm", "mp4");
  const pieces = [];
  await behind.writeTo((bytes) => pieces.push(bytes.slice()));
  check(same(new Uint8Array(await new Blob(pieces).arrayBuffer()), wholeRecording.bytes), `${what}: remux of a WebM file behind read writes what convert does`);
  // The audio track's packets as an encoder would emit them, into an M4A:
  // the sizes and times are the fixture's own.
  const rows = decode(read("mp4/h264-aac.packets.txt")).trim().split("\n");
  const timescales = rows[0].split(" ").slice(1).map(Number);
  const mux = module.createMuxer("m4a", { audio: { codec: "mp4a.40.2", sampleRate: 22050, numberOfChannels: 1 } });
  for (const row of rows.slice(1)) {
    const [stream, pts, , duration, size, offset] = row.split(" ").map(Number);
    if (stream !== 1) continue;
    const data = clip.subarray(offset, offset + size);
    await mux.addAudioChunk({
      type: "key",
      timestamp: Math.round(pts * 1e6 / timescales[stream]),
      duration: Math.round(duration * 1e6 / timescales[stream]),
      byteLength: data.length,
      copyTo(destination) {
        new Uint8Array(destination.buffer ?? destination, destination.byteOffset ?? 0).set(data);
      },
    });
  }
  const finished = await mux.finish();
  const written = await module.probe(new Blob([finished.bytes]));
  check(written.brand === "M4A" && written.tracks.length === 1 && written.tracks[0].samples === 23, `${what}: createMuxer writes an M4A: ${JSON.stringify(written)}`);
  return finished.bytes;
};
for (const [what, path] of [["small", smallPath], ["fast", fastPath], ["threaded", threadedPath]]) {
  if (!path) continue;
  const names = exported(path);
  for (const name of MEDIA_EXPORTS) {
    check(names.includes(name) === has("media"), `the ${what} build ${has("media") ? "lacks" : "has"} the media export ${name}`);
  }
  for (const name of DECODE_EXPORTS) {
    check(names.includes(name) === has("audio"), `the ${what} build ${has("audio") ? "lacks" : "has"} the decode export ${name}`);
  }
  const encodes = has("audio") || has("media");
  for (const name of ENCODER_EXPORTS) {
    check(names.includes(name) === encodes, `the ${what} build ${encodes ? "lacks" : "has"} the encoder export ${name}`);
  }
}
/** `createAudioEncoder` on `module` for a second and a bit of a tone: its packets, config and padding. */
const RATE = 48000;
const SOUNDING = RATE + 777;
const encoded = async (module) => {
  const planes = [440, 554].map((pitch) => Float32Array.from({ length: SOUNDING }, (_, index) => Math.sin(index / RATE * pitch * 2 * Math.PI) * 0.5));
  const encoder = await module.createAudioEncoder("aac", { sampleRate: RATE, channels: 2, quality: 70 });
  const packets = [];
  for (let start = 0; start < SOUNDING; start += 5000) {
    packets.push(...await encoder.encode(planes.map((plane) => plane.subarray(start, start + 5000))));
  }
  const { packets: last, padding } = await encoder.finish();
  packets.push(...last);
  return { encoder, packets, padding };
};
// With containers, a page that exports video encodes its sound with this
// bundle alone: the full module's packets to the byte, and an MP4 of them
// that states their priming and padding to the sample.
const encodesAsFull = async (module, what) => {
  if (!has("media")) {
    return;
  }
  const { Sublime: Full } = await import("./sublime.js");
  const full = await Full.load(readFileSync("wasm/target/wasm32-unknown-unknown/release/sublime_wasm.wasm"));
  const theirs = await encoded(full);
  const { encoder, packets, padding } = await encoded(module);
  check(packets.length === theirs.packets.length && packets.every((packet, index) => same(packet, theirs.packets[index])) && padding === theirs.padding, `${what}: createAudioEncoder writes the full module's packets: ${packets.length} and ${theirs.packets.length}`);
  check(same(new Uint8Array(encoder.config.description), new Uint8Array(theirs.encoder.config.description)), `${what}: the encoder's config is the full module's`);
  const mux = module.createMuxer("mp4");
  const track = mux.addTrack(encoder.config, { encoderDelay: encoder.encoderDelay });
  for (const [index, packet] of packets.entries()) {
    await mux.addChunk(track, packet, { timestamp: Math.round(index * 1024 / RATE * 1e6), key: true });
  }
  await mux.setPadding(track, padding);
  const { bytes } = await mux.finish();
  const demuxer = await module.openDemuxer(new Blob([bytes]));
  const [sound] = demuxer.tracks;
  check(sound.codec === "aac" && sound.encoderDelay === 1024 && sound.padding === padding && packets.length * 1024 === 1024 + SOUNDING + padding, `${what}: the MP4's priming and padding: ${sound.encoderDelay}, ${sound.padding} (${padding})`);
  demuxer.close();
};
/** Decodes a FLAC in Ogg on `sublime` (`decodeAudio`), or checks that the build says it does not decode. */
const decoded = async (sublime, what) => {
  const file = new Blob([read("containers/tone-flac.oga")]);
  if (!has("audio")) {
    let refused = "";
    try {
      await sublime.probeAudio(file);
    } catch (error) {
      refused = error.message;
    }
    check(refused.includes("not decoded in this build"), `${what} probeAudio without audio: ${refused}`);
    return null;
  }
  const info = await sublime.probeAudio(file);
  check(info.codec === "flac" && info.container === "ogg" && info.decodable, `${what} probeAudio: ${JSON.stringify(info)}`);
  const samples = [];
  const summary = await sublime.decodeAudio(file, { chunkFrames: 4096, onChunk: (chunk) => samples.push(...chunk.channels[0]) });
  check(samples.length === info.frames && summary.frames === info.frames, `${what} decodeAudio: ${samples.length} frames of ${info.frames}`);
  // The codecs decoded only here: AAC, ALAC, Vorbis, Opus.
  for (const [path, codec] of [["mp4/aac-tags-cover.m4a", "aac"], ["mp4/alac.m4a", "alac"], ["containers/tone-vorbis.ogg", "vorbis"], ["containers/tone.opus", "opus"]]) {
    let frames = 0;
    const decodedSummary = await sublime.decodeAudio(new Blob([read(path)]), {
      onChunk: (chunk) => {
        frames += chunk.channels[0].length;
        samples.push(...chunk.channels[0].subarray(0, 64));
      },
    });
    check(decodedSummary.codec === codec && frames > 4096, `${what} decodeAudio ${path}: ${frames} frames, ${JSON.stringify(decodedSummary)}`);
  }
  return samples;
};
// Which loader file a module asks for follows from these: the loaders
// import `sublime-media.js` for a module that exports `mux_open`. Without
// media they were loaded above from a directory that has no such file;
// with it, `media` below runs that file's `probe`, `remux` and muxer.
if (has("media")) {
  const clip = read("mp4/h264-aac.mp4");
  const mov = convert("h264-aac", clip, "mp4", "mov");
  check(decode(mov.slice(4, 12)) === "ftypqt  ", "mp4 -> mov is a QuickTime file");
  convert("h264-aac", clip, "mp4", "m4a", { "strip-metadata": true });
  convert("h264-aac", clip, "mp4", "mp4", { layout: "fragmented" });
  const matroska = read("containers/h264-aac-srt.mkv");
  const fromMatroska = convert("h264-aac-srt", matroska, "mkv", "mp4", { "drop-unsupported": true });
  // Without the option a copy is refused for what the target cannot hold, as data.
  const unheld = small.convert(read("containers/vp9-vorbis.webm"), "webm", "mp4");
  check(unheld.status === "failed" && unheld.error?.code === "stream-unsupported" && unheld.error.target === "mp4" && unheld.error.streams.length === 1 && unheld.error.streams[0].kind === "audio", `webm with Vorbis -> mp4 is refused: ${unheld.status} ${JSON.stringify(unheld.error)}`);
  convert("cues", read("subtitle/cues.srt"), "srt", "vtt");
  convert("cues-track", read("subtitle/mp4box-tx3g.mp4"), "mp4", "vtt");
  check(decode(fromMatroska.slice(4, 8)) === "ftyp", "mkv -> mp4 is an MP4");
  convert("vp8-opus", read("containers/vp8-opus.webm"), "webm", "mkv");
  convert("tone", read("containers/tone.opus"), "opus", "ogg");
  // A FLAC file's frames, copied out of Ogg and back in: no codec.
  const frames = convert("tone-flac", read("containers/tone-flac.oga"), "ogg", "flac");
  check(decode(frames.slice(0, 4)) === "fLaC", "ogg -> flac is a FLAC file");
  convert("tone-flac", frames, "flac", "ogg");
  convert("tone-flac", frames, "flac", "mkv");
  convert("h264-aac", read("ts/h264-aac.ts"), "ts", "mp4");
  // The sound alone, a mute, the tags gone, a cut: what a video page asks.
  const webm = read("containers/vp8-opus.webm");
  const sound = convert("vp8-opus", webm, "webm", "opus", { "no-video": true });
  check(decode(sound.slice(0, 4)) === "OggS", "webm -> opus is an Ogg file");
  convert("vp8-opus", webm, "webm", "webm", { "no-audio": true, "strip-metadata": true });
  convert("h264-aac", clip, "mp4", "mp4", { rotate: 90 });
  convert("h264-aac", clip, "mp4", "mp4", { start: "0", end: "0.5" });
}
if (has("media") && !has("audio")) {
  // No audio codec: a WAV is not this build's, whatever it is asked to
  // become, and FLAC is carried but neither decoded nor encoded.
  const wave = read("wav/pcm16-stereo.wav");
  check(!listed.includes("wav") && !listed.includes("aiff") && listed.includes("flac"), `media alone lists ${listed}`);
  for (const [from, to] of [["wav", "flac"], ["flac", "wav"], ["wav", "aiff"], ["wav", "ogg"]]) {
    const result = small.convert(wave, from, to);
    check(result.status === "unknown-format" && result.message.includes("is not in this build") && result.message.includes("audio family"), `media alone, ${from} -> ${to}: ${result.status} ${result.message}`);
  }
  check(!small.paths().some((path) => path.from === "wav" || path.to === "wav" || path.to === "aiff"), "media alone has no path with a WAV or an AIFF");
}
if (has("media", "audio")) {
  // Both: a WAV reaches a container through the FLAC codec, and a FLAC
  // track comes back out as samples.
  const wave = read("wav/pcm16-stereo.wav");
  const ogg = convert("pcm16-stereo", wave, "wav", "ogg");
  check(decode(ogg.slice(0, 4)) === "OggS", "wav -> ogg is an Ogg file");
  check(same(convert("pcm16-stereo", ogg, "ogg", "wav"), wave), "wav -> ogg -> wav gives the WAV back");
}
if (has("audio")) {
  const song = read("wma/ffmpeg-v2-44100-2-128k.wma");
  if (has("wma")) {
    check(decode(convert("tone", song, "wma", "wav").slice(0, 4)) === "RIFF", "wma -> wav is a WAV file");
  } else {
    const refused = small.convert(song, "wma", "wav");
    check(refused.message.includes("it comes with the wma family"), `wma names its family: ${refused.message}`);
  }
}
await encodesAsFull(small, "small");
if (fast) {
  await encodesAsFull(fast, "fast");
}
const muxed = await media(small, "small");
const sounds = await decoded(small, "small");
if (fast) {
  const fastSounds = await decoded(fast, "fast");
  check(!sounds || fastSounds.every((sample, index) => Object.is(sample, sounds[index])), "the small and fast builds decode the same samples");
}
if (fast) {
  const other = await media(fast, "fast");
  check(!muxed || same(other, muxed), "the small and fast builds' muxers write the same file");
}
if (has("data")) {
  const json = convert("rows", encode("a,b\n1,2\n"), "csv", "json");
  check(decode(json).includes("\"a\""), "csv -> json");
  convert("rows", json, "json", "yaml");
  convert("numbers", read("toml/numbers.toml"), "toml", "json");
  convert("rows", json, "json", "xml");
  convert("rows", encode("a,b\n1,2\n"), "csv", "tsv");
}
if (has("data") && !has("data-extra")) {
  const refused = small.convert(read("sqlite/one-table.db"), "sqlite", "json");
  check(refused.message.includes("it comes with the data-extra family"), `sqlite names its family: ${refused.message}`);
}
if (has("data-extra")) {
  check(decode(convert("one-table", read("sqlite/one-table.db"), "sqlite", "json")) === decode(read("sqlite/one-table.json")), "sqlite -> json");
  convert("kinds", read("sqlite/kinds.db"), "sqlite", "csv");
  const array = convert("numbers", encode("a,b\n1,2.5\n3,4\n"), "csv", "npy");
  check(decode(convert("numbers", array, "npy", "csv")).startsWith("a,b\n"), "csv -> npy -> csv keeps the names");
  const card = encode("BEGIN:VCARD\r\nVERSION:3.0\r\nN:Lind;Ann;;;\r\nFN:Ann Lind\r\nEND:VCARD\r\n");
  check(decode(convert("card", card, "vcf", "csv")).includes("Ann Lind"), "vcf -> csv");
  const event = encode("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:x\r\nBEGIN:VEVENT\r\nUID:1\r\nDTSTART:20240105T090000Z\r\nSUMMARY:Tea\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n");
  check(decode(convert("event", event, "ics", "csv")).includes("Tea"), "ics -> csv");
}
if (has("data", "spreadsheets")) {
  const rows = encode("name,amount,day\nAnn,1234.5,2024-01-05\n");
  for (const book of ["xlsx", "ods"]) {
    const bytes = convert("rows", rows, "csv", book);
    check(decode(convert("rows", bytes, book, "csv")) === decode(rows), `csv -> ${book} -> csv keeps the rows`);
  }
  convert("date1904", read("xlsx/date1904.xlsx"), "xlsx", "json");
  if (has("data-extra")) convert("kinds", read("sqlite/kinds.db"), "sqlite", "xlsx");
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
if (has("svg")) {
  // A drawing's text is set in the fonts added.
  const added = small.addFont(read("fonts/DroidSans.ttf"));
  check(added.family === "Droid Sans", `addFont for SVG reads a font: ${JSON.stringify(added)}`);
  small.clearFonts();
}
if (!has("pdf") && !has("svg")) {
  let refused = "";
  try { small.addFont(read("fonts/DroidSans.ttf")); } catch (error) { refused = error.message; }
  check(refused.includes("not in this build"), `addFont without PDF or SVG: ${refused}`);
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
const hostileCases = [];
for (const line of readFileSync(`${directory}/cases.txt`, "utf8").split("\n")) {
  if (!line.trim() || line.startsWith("#")) continue;
  const [name, to, expect] = line.trim().split(/\s+/);
  const from = small.formatFor(name);
  const target = small.formatFor(`x.${to}`);
  if (!from || !target) continue;
  const bytes = new Uint8Array(readFileSync(`${directory}/${name}`));
  const result = small.convert(bytes, from, target);
  if (result.status === "no-path") continue;
  hostileCases.push({ name, bytes, from, to: target, expect });
  const ended = result.status.startsWith("converted") ? "ok" : "error";
  check(!result.crashed && (ended === expect || expect === "any"), `hostile ${name} -> ${to}: ${result.status} ${result.message}, expected ${expect}`);
}

// The threaded bundle, and the full threaded module on the same cases.
if (threadedPath) {
  const { SublimeThreads } = await import(new URL("sublime-threads.js", loaders));
  const threaded = await SublimeThreads.load(new Uint8Array(readFileSync(threadedPath)), { threads: 4 });
  // The full module has the containers, so its loader is the one with `sublime-media.js` beside it.
  const { SublimeThreads: FullThreads } = await import("./sublime-threads.js");
  const full = await FullThreads.load(new Uint8Array(readFileSync(fullThreadedPath)), { threads: 4 });
  check(threaded.threaded, "the threaded bundle runs on threads");
  const threadedFormats = (await threaded.formats()).map((format) => format.id);
  check(threadedFormats.join(",") === listed.join(","), `the threaded bundle lists what the small one does: ${threadedFormats}`);
  const refused = await threaded.convert(encode("x"), absent[0], listed[0]);
  check(refused.status === "unknown-format" && refused.message.includes("is not in this build"), `threaded ${absent[0]}: ${refused.status} ${refused.message}`);
  for (const { name, bytes, from, to, options, expected, status } of cases) {
    const mine = await threaded.convert(bytes, from, to, options);
    check(mine.status === status && same(mine.bytes, expected), `threaded ${name} ${from} -> ${to}: ${mine.status}, differs from the small bundle`);
    const theirs = await full.convert(bytes, from, to, options);
    check(same(theirs.bytes, mine.bytes), `threaded ${name} ${from} -> ${to}: differs from the full threaded module`);
  }
  for (const { name, bytes, from, to, expect } of hostileCases) {
    const result = await threaded.convert(bytes, from, to);
    const ended = result.status.startsWith("converted") ? "ok" : "error";
    check(!result.crashed && (ended === expect || expect === "any"), `threaded hostile ${name} -> ${to}: ${result.status} ${result.message}, expected ${expect}`);
  }
  if (has("images")) {
    const pixels = await threaded.encodeRGBA(wide, high, rgba, "png");
    check(same(pixels.bytes, drawn.bytes), "threaded encodeRGBA writes what the small bundle wrote");
  }
  const samples = await threaded.encodeAudio(tone, { sampleRate: 44100, channels: 1 }, "mp3");
  check(samples.status === sung.status && !samples.crashed && same(samples.bytes, sung.bytes), `threaded encodeAudio writes what the small bundle wrote: ${samples.status} ${samples.message}`);
  const samplesM4a = await threaded.encodeAudio(tone, { sampleRate: 44100, channels: 1 }, "m4a");
  check(samplesM4a.status === sungM4a.status && same(samplesM4a.bytes, sungM4a.bytes), `threaded encodeAudio -> m4a writes what the small bundle wrote: ${samplesM4a.status} ${samplesM4a.message}`);
  const threadedSounds = await decoded(threaded, "threaded");
  check(!sounds || threadedSounds.every((sample, index) => Object.is(sample, sounds[index])), "the threaded build decodes what the small one does");
  await encodesAsFull(threaded, "threaded");
  const other = await media(threaded, "threaded");
  check(!muxed || same(other, muxed), "the threaded build's muxer writes what the small bundle's wrote");
  threaded.close();
  full.close();
}

if (failures.length) {
  console.error(`bundle ${familyList}: ${failures.length} failure(s)\n  ` + failures.join("\n  "));
  process.exit(1);
}
const builds = ["small", fast ? "fast" : null, threadedPath ? "threaded" : null].filter(Boolean).join(", ");
console.log(`bundle ${familyList} (${builds}): ${listed.length} formats, ${absent.length} not in this build, ${cases.length} conversions, ${hostileCases.length} hostile cases; passed`);
