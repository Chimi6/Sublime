// The builds of the module are one converter: whatever the small module
// writes, the fast one (opt-level 3, SIMD) and the threaded one (the fast
// one's code on several threads) must write byte for byte. Runs a
// conversion through every image codec, a few documents, the audio
// codecs and the media containers in each and compares the results; the threaded module at several thread counts,
// since how many threads there are must not show in the file. Run from the
// repository root:
//   node wasm/agree.mjs <sublime.wasm> <sublime-fast.wasm> [<sublime-threads.wasm>]
import { readFileSync } from "node:fs";
import { Sublime } from "./sublime.js";
import { SublimeThreads } from "./sublime-threads.js";

const [smallPath, fastPath, threadedPath] = process.argv.slice(2);
const small = await Sublime.load(readFileSync(smallPath));
// The others, each with a name for the report. Awaiting a result that is
// not a promise is harmless, so one loop serves both loaders.
const others = [["the fast module", await Sublime.load(readFileSync(fastPath))]];
// Two threads, a count that divides nothing evenly, and the default cap.
for (const threads of threadedPath ? [2, 5, 8] : []) {
  const threaded = await SublimeThreads.load(readFileSync(threadedPath), { threads });
  others.push([`the threaded module on ${threads} threads`, threaded]);
}
const failures = [];

const same = async (name, bytes, from, to, options = {}) => {
  const one = small.convert(bytes, from, to, options);
  if (!one.status.startsWith("converted")) {
    failures.push(`${name} ${from} -> ${to}: ${one.status} ${one.message}`);
  }
  for (const [title, module] of others) {
    const other = await module.convert(bytes, from, to, options);
    const equal = one.status === other.status
      && one.bytes.length === other.bytes.length
      && one.bytes.every((byte, index) => byte === other.bytes[index]);
    if (!equal) {
      failures.push(`${name} ${from} -> ${to}: ${title} differs (${one.status}, ${one.bytes.length} bytes; ${other.status}, ${other.bytes.length} bytes ${other.message})`);
    }
  }
  return one.bytes;
};

const read = (path) => new Uint8Array(readFileSync(`tests/fixtures/${path}`));
const heic = read("heic/apple-photo.heic");
const png = await same("apple-photo", heic, "heic", "png");
const jpeg = await same("apple-photo", png, "png", "jpeg");
await same("apple-photo", heic, "heic", "jpeg");
await same("apple-photo", jpeg, "jpeg", "png");
await same("apple-photo", jpeg, "jpeg", "webp");
await same("apple-photo", png, "png", "webp", { effort: "fast" });
await same("apple-photo", png, "png", "heic", { effort: "fast" });
await same("apple-photo", png, "png", "heic", { quality: 80 });
await same("apple-photo", png, "png", "tiff");
await same("apple-photo", png, "png", "pdf");
await same("apple-photo", png, "png", "webp");
await same("apple-photo", png, "png", "webp", { effort: "max", width: 300 });
for (const effort of ["fast", "balanced", "max"]) {
  await same("apple-photo", png, "png", "webp", { quality: 75, effort });
}
// Curves are fitted with functions of our own, not a platform's.
await same("apple-photo", png, "png", "svg");
await same("apple-photo", jpeg, "jpeg", "svg", { colors: 8 });
await same("apple-photo", png, "png", "svg", { colors: "bw", smoothing: 80, corners: 90 });
await same("apple-photo", jpeg, "jpeg", "png", { effort: "fast" });
// Pixels in hand, through each module's encodeRGBA.
{
  const pam = await same("apple-photo", png, "png", "pam");
  const header = new TextDecoder().decode(pam.subarray(0, 100));
  const [width, height, depth] = ["WIDTH", "HEIGHT", "DEPTH"].map((key) => Number(header.match(new RegExp(`${key} (\\d+)`))[1]));
  const samples = pam.subarray(pam.length - width * height * depth);
  const rgba = new Uint8ClampedArray(width * height * 4).fill(255);
  for (let pixel = 0; pixel < width * height; pixel++) {
    rgba.set(samples.subarray(pixel * depth, pixel * depth + 3), pixel * 4);
  }
  const rgb = new Uint8Array(width * height * 3);
  for (let pixel = 0; pixel < width * height; pixel++) {
    rgb.set(samples.subarray(pixel * depth, pixel * depth + 3), pixel * 3);
  }
  const cases = [
    ["encodeRGBA", rgba, "png", {}], ["encodeRGBA", rgba, "png", { effort: "fast" }],
    ["encodeRGBA", rgba, "jpeg", { quality: 85 }], ["encodeRGBA", rgba, "webp", { effort: "fast" }], ["encodeRGBA", rgba, "webp", { quality: 60 }],
    ["encodeRGBA", rgba, "heic", { effort: "fast" }], ["encodeRGBA", rgba, "png", { width: 64 }],
    ["encodeRGB", rgb, "png", {}], ["encodeRGB", rgb, "jpeg", { quality: 85 }],
  ];
  for (const [method, pixels, to, options] of cases) {
    const one = small[method](width, height, pixels, to, options);
    if (!one.status.startsWith("converted")) {
      failures.push(`${method} -> ${to}: ${one.status} ${one.message}`);
    }
    for (const [title, module] of others) {
      const other = await module[method](width, height, pixels, to, options);
      const equal = one.status === other.status && one.bytes.length === other.bytes.length
        && one.bytes.every((byte, index) => byte === other.bytes[index]);
      if (!equal) {
        failures.push(`${method} -> ${to} ${JSON.stringify(options)}: ${title} differs (${one.status}, ${one.bytes.length} bytes; ${other.status}, ${other.bytes.length} bytes ${other.message})`);
      }
    }
  }
}
// Samples in hand, through each module's encodeAudio, in each form.
{
  const frames = 30000;
  const channels = [220, 331].map((hertz) => Float32Array.from({ length: frames }, (_, frame) => 0.5 * Math.sin(2 * Math.PI * hertz * frame / 48000)));
  const interleaved = Float32Array.from({ length: frames * 2 }, (_, index) => channels[index % 2][index >> 1]);
  const sixteen = Int16Array.from(interleaved, (sample) => Math.round(sample * 32767));
  const cases = [
    ["a channel each", channels, { sampleRate: 48000 }, "mp3", { quality: 80 }],
    ["a channel each", channels, { sampleRate: 48000 }, "mp3", { bitrate: 128 }],
    ["float frames", interleaved, { sampleRate: 48000, channels: 2 }, "mp3", {}],
    ["16-bit frames", sixteen, { sampleRate: 48000, channels: 2 }, "mp3", { quality: 50 }],
    ["16-bit frames", sixteen, { sampleRate: 48000, channels: 2 }, "flac", {}],
    ["a channel each", channels, { sampleRate: 48000 }, "flac", { effort: "fast" }],
    ["16-bit frames", sixteen, { sampleRate: 48000, channels: 2 }, "wav", {}],
    ["a channel each", channels, { sampleRate: 48000 }, "m4a", { quality: 80 }],
    ["float frames", interleaved, { sampleRate: 48000, channels: 2 }, "m4a", { bitrate: 96, effort: "fast" }],
    ["16-bit frames", sixteen, { sampleRate: 48000, channels: 2 }, "aac", { bitrate: 128 }],
    ["16-bit frames", sixteen, { sampleRate: 48000, channels: 2 }, "aac", { quality: 30, effort: "max" }],
  ];
  for (const [form, pcm, spec, to, options] of cases) {
    const one = small.encodeAudio(pcm, spec, to, options);
    if (!one.status.startsWith("converted")) {
      failures.push(`encodeAudio (${form}) -> ${to}: ${one.status} ${one.message}`);
    }
    for (const [title, module] of others) {
      const other = await module.encodeAudio(pcm, spec, to, options);
      const equal = one.status === other.status && one.bytes.length === other.bytes.length
        && one.bytes.every((byte, index) => byte === other.bytes[index]);
      if (!equal) {
        failures.push(`encodeAudio (${form}) -> ${to} ${JSON.stringify(options)}: ${title} differs (${one.status}, ${one.bytes.length} bytes; ${other.status}, ${other.bytes.length} bytes ${other.message})`);
      }
    }
  }
}
const pages = read("pages/text-styles.pages");
await same("text-styles", pages, "pages", "docx");
await same("text-styles", pages, "pages", "markdown");
await same("lists", read("pages/reference/lists.docx"), "docx", "epub");

// A picture large enough that every threaded reader and writer splits its
// work (the fixtures are too small for some): 1280 by 960, gradients and a
// pattern under noise, made here so that no megabytes are committed.
const [width, height] = [1280, 960];
const head = new TextEncoder().encode(`P6\n${width} ${height}\n255\n`);
const ppm = new Uint8Array(head.length + width * height * 3);
ppm.set(head);
let seed = 1;
let at = head.length;
for (let y = 0; y < height; y += 1) {
  for (let x = 0; x < width; x += 1) {
    seed = (Math.imul(seed, 1103515245) + 12345) >>> 0;
    const noise = seed >>> 28;
    ppm[at] = (128 + 100 * Math.sin(x / 97) + noise) & 255;
    ppm[at + 1] = (128 + 90 * Math.cos(y / 61) + noise) & 255;
    ppm[at + 2] = (((x ^ y) >> 3) + noise) & 255;
    at += 3;
  }
}
const largePng = await same("large", ppm, "ppm", "png");
const largeJpeg = await same("large", ppm, "ppm", "jpeg", { quality: 85 });
await same("large", ppm, "ppm", "webp", { effort: "fast" });
await same("large", ppm, "ppm", "webp", { quality: 80 });
const largeHeic = await same("large", ppm, "ppm", "heic", { effort: "fast" });
await same("large", largePng, "png", "jpeg");
await same("large", largePng, "png", "ppm");
await same("large", largeJpeg, "jpeg", "png", { effort: "fast" });
await same("large", largeJpeg, "jpeg", "webp");
await same("large", largeHeic, "heic", "png", { effort: "fast" });
await same("large", largeHeic, "heic", "jpeg");

// Audio: the FLAC encoder codes its frames on as many threads as the module
// has and writes them in order, with the signature of the samples amended
// into the stream's description at the end, so the file must be the same
// from every module. Six seconds of stereo (64 frames at the default block):
// two tones that drift apart and noise.
const frames = 6 * 44100;
const wav = new Uint8Array(44 + frames * 4);
const view = new DataView(wav.buffer);
wav.set(new TextEncoder().encode("RIFF"), 0);
view.setUint32(4, 36 + frames * 4, true);
wav.set(new TextEncoder().encode("WAVEfmt "), 8);
[16, 1 | (2 << 16), 44100, 44100 * 4, 4 | (16 << 16)].forEach((field, index) => view.setUint32(16 + index * 4, field, true));
wav.set(new TextEncoder().encode("data"), 36);
view.setUint32(40, frames * 4, true);
let audioSeed = 7;
for (let frame = 0; frame < frames; frame++) {
  audioSeed = (Math.imul(audioSeed, 1103515245) + 12345) >>> 0;
  const noise = (audioSeed >>> 16) % 600 - 300;
  const time = frame / 44100;
  view.setInt16(44 + frame * 4, 9000 * Math.sin(time * 2764) + 4000 * Math.sin(time * 9111) + noise, true);
  view.setInt16(46 + frame * 4, 9000 * Math.sin(time * (2764 + time * 40)) + noise / 2, true);
}
for (const effort of ["fast", "balanced", "max"]) {
  const flac = await same("tones", wav, "wav", "flac", { effort });
  if (flac.subarray(26, 42).every((byte) => byte === 0)) {
    failures.push(`tones wav -> flac (${effort}): the stream is not signed`);
  }
  const back = await same("tones", flac, "flac", "wav");
  if (back.length !== wav.length || !back.every((byte, index) => byte === wav[index])) {
    failures.push(`tones wav -> flac (${effort}) -> wav is not the WAV`);
  }
}
const tonesAiff = await same("tones", wav, "wav", "aiff");
await same("tones", tonesAiff, "aiff", "flac");
// MP3: frames are analysed on as many threads as the module has and written
// in order, each leaning on the bits the ones before left over; the file
// must be the same from every module, at every rate and effort, and decode
// to the same samples.
for (const options of [{}, { quality: 50, effort: "fast" }, { bitrate: 128 }, { quality: 100, effort: "max" }]) {
  const mp3 = await same("tones", wav, "wav", "mp3", options);
  const decoded = await same("tones", mp3, "mp3", "wav");
  if (decoded.length !== wav.length) {
    failures.push(`tones wav -> mp3 ${JSON.stringify(options)} -> wav is ${decoded.length} bytes of ${wav.length}`);
  }
}

// AAC: in an M4A file (whose edit list cuts the priming and padding, so
// it decodes as long as the WAV) and as ADTS, the same from every module.
for (const options of [{}, { bitrate: 128 }, { quality: 40, effort: "fast" }]) {
  const m4a = await same("tones", wav, "wav", "m4a", options);
  const decoded = await same("tones", m4a, "m4a", "wav");
  if (decoded.length !== wav.length) {
    failures.push(`tones wav -> m4a ${JSON.stringify(options)} -> wav is ${decoded.length} bytes of ${wav.length}`);
  }
  await same("tones", wav, "wav", "aac", options);
}

// Media containers: a copy and its index, written the same by each.
const clip = read("mp4/h264-aac.mp4");
const mov = await same("h264-aac", clip, "mp4", "mov");
await same("h264-aac", mov, "mov", "mp4", { layout: "fragmented" });
await same("h264-aac", clip, "mp4", "m4a", { "strip-metadata": true });
await same("h264-aac", clip, "mp4", "mp4", { rotate: 90, start: 0.5, layout: "end" });
await same("h264-pcm", read("mp4/h264-pcm.mov"), "mov", "mp4");

// The fast and the threaded module's JPEG codec runs hand-written vector
// kernels where the small one runs scalar loops (`src/simd`): a kernel takes a row in steps of
// eight or sixteen samples and leaves the rest to the loop, so every width
// around those steps goes through both, as noise, at a quality that halves
// the chroma (85) and one that does not (95), and back.
const noiseOf = (width, height) => {
  const head = new TextEncoder().encode(`P6\n${width} ${height}\n255\n`);
  const image = new Uint8Array(head.length + width * height * 3);
  image.set(head);
  let seed = width * 7919 + height;
  for (let index = head.length; index < image.length; index++) {
    seed = (Math.imul(seed, 1103515245) + 12345) >>> 0;
    image[index] = seed >>> 16;
  }
  return image;
};
for (let width = 1; width <= 70; width++) {
  for (const height of [1, 2, 19]) {
    const image = noiseOf(width, height);
    for (const quality of [85, 95]) {
      const name = `noise ${width}x${height} quality ${quality}`;
      const written = await same(name, image, "ppm", "jpeg", { quality });
      await same(name, written, "jpeg", "ppm");
    }
  }
}

for (const [, module] of others) {
  module.close?.();
}
if (failures.length) {
  console.error("the modules disagree:\n  " + failures.join("\n  "));
  process.exit(1);
}
console.log(`the ${others.length > 1 ? "three" : "two"} modules agree`);
