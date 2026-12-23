// `decodeAudio` and `probeAudio` through the module under node: every WAV,
// AIFF, FLAC, MP3, AAC, ALAC, Vorbis and Opus fixture decodes to what
// `convert` writes as a WAV (bit for bit at full scale; an MP3 and AAC
// once rounded to the 16 bits `convert` writes), chunks are the size asked for and follow one another,
// a span is exactly those frames of the whole, errors are named, and a
// long file is decoded in the memory of a slice and a chunk. Run from the
// repository root after scripts/check-wasm.sh has built the modules:
//   node wasm/decode.mjs <sublime.wasm>            (the plain loader)
//   node wasm/decode.mjs <sublime-threads.wasm> threads
import { readdirSync, readFileSync } from "node:fs";
import { Sublime } from "./sublime.js";
import { SublimeThreads } from "./sublime-threads.js";

const [modulePath, mode] = process.argv.slice(2);
const threaded = mode === "threads";
const module = new Uint8Array(readFileSync(modulePath));
const sublime = threaded ? await SublimeThreads.load(module, { threads: 2 }) : await Sublime.load(module);
const failures = [];
const check = (condition, what) => { if (!condition) failures.push(what); };
const fixture = (path) => new Uint8Array(readFileSync(`tests/fixtures/${path}`));
const listing = (set, extensions) => readdirSync(`tests/fixtures/${set}`)
  .filter((name) => extensions.some((extension) => name.endsWith(extension)))
  .sort()
  .map((name) => `${set}/${name}`);
const blob = (bytes) => new Blob([bytes]);
const rejection = async (run) => {
  try {
    await run();
    return null;
  } catch (error) {
    return error;
  }
};

/** A WAV's samples as planar floats at full scale, as the decoder scales them. */
function wavSamples(bytes) {
  const data = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let at = 12;
  let format;
  let channels;
  let container;
  let bits;
  let samples;
  while (at + 8 <= bytes.length) {
    const id = String.fromCharCode(...bytes.subarray(at, at + 4));
    const size = data.getUint32(at + 4, true);
    const body = at + 8;
    if (id === "fmt ") {
      format = data.getUint16(body, true);
      channels = data.getUint16(body + 2, true);
      container = data.getUint16(body + 14, true);
      bits = container;
      if (format === 0xFFFE) {
        bits = data.getUint16(body + 18, true) || container;
        format = data.getUint16(body + 24, true);
      }
    } else if (id === "data") {
      samples = bytes.subarray(body, body + size);
    }
    at = body + size + (size & 1);
  }
  const width = container / 8;
  const frames = Math.floor(samples.length / width / channels);
  const planar = Array.from({ length: channels }, () => new Float32Array(frames));
  const view = new DataView(samples.buffer, samples.byteOffset, samples.byteLength);
  const scale = 1 / 2 ** (bits - 1);
  for (let frame = 0; frame < frames; frame += 1) {
    for (let channel = 0; channel < channels; channel += 1) {
      const offset = (frame * channels + channel) * width;
      let value;
      if (format === 3) {
        value = width === 4 ? view.getFloat32(offset, true) : view.getFloat64(offset, true);
      } else if (width === 1) {
        value = (view.getUint8(offset) - 128) * scale;
      } else {
        let integer = 0;
        for (let byte = width - 1; byte >= 0; byte -= 1) {
          integer = integer * 256 + view.getUint8(offset + byte);
        }
        if (integer >= 2 ** (container - 1)) integer -= 2 ** container;
        value = Math.fround(Math.fround(integer / 2 ** (container - bits)) * scale);
      }
      planar[channel][frame] = value;
    }
  }
  return planar;
}

/** Every chunk of a decode, joined, and the chunks' shapes. */
async function decodeAll(source, options = {}) {
  const chunks = [];
  const decoding = sublime.decodeAudio(source, options);
  for await (const chunk of decoding) {
    chunks.push(chunk);
  }
  const info = await decoding.info;
  const frames = chunks.reduce((sum, chunk) => sum + chunk.channels[0].length, 0);
  const channels = Array.from({ length: info.channels }, () => new Float32Array(frames));
  let at = 0;
  for (const chunk of chunks) {
    chunk.channels.forEach((samples, index) => channels[index].set(samples, at));
    at += chunk.channels[0].length;
  }
  return { info, channels, chunks, summary: decoding.summary };
}

const sameFloats = (left, right) => left.length === right.length
  && left.every((channel, index) => channel.length === right[index].length
    && new Uint32Array(channel.buffer, channel.byteOffset, channel.length).every(
      (bits, sample) => bits === new Uint32Array(right[index].buffer, right[index].byteOffset, right[index].length)[sample],
    ));

// --- every lossless fixture is what convert writes as a WAV ---
const lossless = [
  ...listing("wav", [".wav"]).map((path) => [path, "wav"]),
  ...listing("aiff", [".aiff", ".aifc"]).map((path) => [path, "aiff"]),
  ...listing("flac", [".flac"]).map((path) => [path, "flac"]),
];
for (const [path, from] of lossless) {
  const bytes = fixture(path);
  // A WAV goes to WAV by way of AIFF: a conversion into its own format
  // is none.
  const aiff = from === "wav" ? await sublime.convert(bytes, "wav", "aiff") : null;
  const wav = aiff ? await sublime.convert(aiff.bytes, "aiff", "wav") : await sublime.convert(bytes, from, "wav");
  check(wav.status.startsWith("converted"), `${path} -> wav: ${wav.status} ${wav.message}`);
  const expected = wavSamples(wav.bytes);
  const decoded = await decodeAll(blob(bytes), { chunkFrames: 1000 });
  check(sameFloats(decoded.channels, expected), `${path}: the samples differ from convert's WAV`);
  let next = 0;
  decoded.chunks.forEach((chunk, index) => {
    check(chunk.frameOffset === next, `${path}: chunk ${index} starts at ${chunk.frameOffset}, not ${next}`);
    check(chunk.sampleRate === decoded.info.sampleRate, `${path}: chunk ${index} rate`);
    if (index + 1 < decoded.chunks.length) check(chunk.channels[0].length === 1000, `${path}: chunk ${index} holds ${chunk.channels[0].length}`);
    next += chunk.channels[0].length;
  });
  // A span: exactly those frames of the whole.
  const frames = expected[0].length;
  const rate = decoded.info.sampleRate;
  const [from3, to3] = [Math.floor(frames / 3), Math.floor((frames * 2) / 3)];
  const span = await decodeAll(blob(bytes), { start: from3 / rate, end: to3 / rate, chunkFrames: 777 });
  check(sameFloats(span.channels, expected.map((channel) => channel.subarray(from3, to3))), `${path}: the span ${from3}..${to3} differs`);
  check(span.chunks.length === 0 || span.chunks[0].frameOffset === from3, `${path}: the span starts at ${span.chunks[0]?.frameOffset}`);
}

// --- every MP3 is what convert writes, once rounded to its 16 bits ---
let mp3s = 0;
for (const path of [...listing("mp3/lame", [".mp3"]), ...listing("mp3/conformance", [".bit"])]) {
  const bytes = fixture(path);
  const wav = await sublime.convert(bytes, "mp3", "wav");
  if (!wav.status.startsWith("converted")) continue;
  const expected = wavSamples(wav.bytes);
  const decoded = await decodeAll({ size: bytes.length, read: (offset, length) => bytes.subarray(offset, offset + length) });
  // Rounded half away from zero, as the conversion rounds.
  const rounded = decoded.channels.map((channel) => Float32Array.from(channel, (sample) => Math.max(-32768, Math.min(32767, Math.sign(sample) * Math.round(Math.abs(sample * 32768)))) / 32768 + 0));
  check(sameFloats(rounded, expected), `${path}: differs from convert's WAV once rounded`);
  mp3s += 1;
}
check(mp3s >= 20, `only ${mp3s} MP3s compared`);
{
  // A span of an MP3: the bit reservoir and the filters are run in
  // before it, so it is the whole decode's frames to the sample.
  const bytes = fixture("mp3/lame/cbr-128-44-joint.mp3");
  const whole = await decodeAll(blob(bytes));
  const rate = whole.info.sampleRate;
  for (const [from, to] of [[5000, 9000], [1, 2], [20000, null]]) {
    const span = await decodeAll(blob(bytes), { start: from / rate, end: to === null ? undefined : to / rate });
    const end = to ?? whole.channels[0].length;
    check(sameFloats(span.channels, whole.channels.map((channel) => channel.subarray(from, end))), `mp3 span ${from}..${to} differs`);
  }
}

// --- containers: what is decoded, what is refused by name ---
for (const path of ["containers/flac-only.mka", "containers/tone-flac.oga", "mp4/flac.mp4", "containers/mp3-only.mka", "mp4/h264-pcm.mov"]) {
  const decoded = await decodeAll(blob(fixture(path)), { chunkFrames: 4096 });
  check(decoded.info.decodable && decoded.channels[0].length > 1000, `${path}: ${JSON.stringify(decoded.info)}`);
}
{
  const ogg = await decodeAll(blob(fixture("containers/tone-flac.oga")));
  const matroska = await decodeAll(blob(fixture("containers/flac-only.mka")));
  check(sameFloats(ogg.channels, matroska.channels), "one FLAC stream in Ogg and in Matroska decodes alike");
}
// --- AAC, ALAC, Vorbis and Opus: what convert writes as a WAV ---
/** Samples rounded to 16 bits as the AAC conversion rounds them: half to even. */
const sixteen = (channels) => channels.map((channel) => Float32Array.from(channel, (sample) => {
  const scaled = sample * 32768;
  let rounded = Math.round(scaled);
  if (Math.abs(scaled % 1) === 0.5 && rounded % 2 !== 0) rounded -= 1;
  return Math.max(-32768, Math.min(32767, rounded)) / 32768 + 0;
}));
/** The root of the power of `left` less `right` over that of `right`, `right` read `shift` frames early. */
const relative = (left, right, shift) => {
  let difference = 0;
  let power = 0;
  left.forEach((channel, index) => {
    for (let frame = shift; frame < channel.length; frame += 1) {
      const wanted = right[index][frame - shift];
      difference += (channel[frame] - wanted) ** 2;
      power += wanted ** 2;
    }
  });
  return Math.sqrt(difference / Math.max(power, Number.MIN_VALUE));
};
let codecFiles = 0;
const codecs = [
  ...listing("aac", [".aac"]).map((path) => [path, "aac", "aac"]),
  ...listing("aac", [".m4a"]).map((path) => [path, "m4a", "aac"]),
  ...listing("alac", [".m4a"]).map((path) => [path, "m4a", "alac"]),
  ...listing("vorbis", [".ogg"]).map((path) => [path, "ogg", "vorbis"]),
  ...listing("opus", [".opus"]).map((path) => [path, "opus", "opus"]),
  ...listing("wma", [".wma"]).filter((path) => !path.includes("encrypted")).map((path) => [path, "wma", "wma"]),
  ["opus/ffmpeg-stereo.webm", "webm", "opus"],
  ["containers/vp9-vorbis.webm", "webm", "vorbis"],
];
for (const [path, from, codec] of codecs) {
  const bytes = fixture(path);
  const wav = await sublime.convert(bytes, from, "wav");
  check(wav.status.startsWith("converted"), `${path} -> wav: ${wav.status} ${wav.message}`);
  const expected = wavSamples(wav.bytes);
  const decoded = await decodeAll(blob(bytes), { chunkFrames: 4000 });
  check(decoded.info.codec === codec && decoded.info.decodable, `${path}: ${JSON.stringify(decoded.info)}`);
  const lossy16 = codec === "aac" || codec === "wma";
  const samples = lossy16 ? sixteen(decoded.channels) : decoded.channels;
  check(sameFloats(samples, expected), `${path}: differs from convert's WAV${lossy16 ? " once rounded" : ""}`);
  codecFiles += 1;
}
check(codecFiles >= 30, `only ${codecFiles} AAC, ALAC, Vorbis, Opus and WMA files compared`);
// A span of each: those frames of the whole, read from the middle. AAC's
// perceptual noise substitution draws from a generator that runs through
// the stream, so after a seek its noise is another draw: the frames are
// the whole's, the noise a few hundredths of the signal.
for (const [path, exact] of [
  ["aac/lc-128-44-stereo.aac", false],
  ["aac/fdk-24-16-mono.aac", true],
  ["aac/lc-96-44.m4a", false],
  ["alac/24-48-stereo.m4a", true],
  ["vorbis/stereo-44k-q5.ogg", true],
  ["opus/hybrid-stereo.opus", true],
  ["wma/made-noise-stereo.wma", true],
  ["opus/ffmpeg-stereo.webm", true],
]) {
  const bytes = fixture(path);
  const whole = await decodeAll(blob(bytes));
  const frames = whole.channels[0].length;
  const rate = whole.info.sampleRate;
  for (const [from, to] of [[Math.floor(frames / 3), Math.floor((frames * 2) / 3)], [1024 * 5 + 7, 1024 * 9]]) {
    const span = await decodeAll(blob(bytes), { start: from / rate, end: to / rate, chunkFrames: 777 });
    const want = whole.channels.map((channel) => channel.subarray(from, to));
    check(span.chunks[0]?.frameOffset === from && span.channels[0].length === to - from, `${path}: the span ${from}..${to} is ${span.chunks[0]?.frameOffset} + ${span.channels[0].length}`);
    if (exact) {
      check(sameFloats(span.channels, want), `${path}: the span ${from}..${to} differs`);
    } else {
      const aligned = relative(span.channels, want, 0);
      const early = relative(span.channels, want, 1);
      check(aligned <= 0.1 && aligned < early, `${path}: the span ${from}..${to} differs by ${aligned} (a frame off: ${early})`);
    }
  }
}
{
  // HE-AAC: band replication and parametric stereo, at twice the core's
  // rate, with nothing to warn of; an ADTS stream's first frame says so.
  for (const [path, from, channels] of [["aac/he-48-44-stereo.aac", "aac", 2], ["aac/he-24-32-mono.aac", "aac", 1], ["aac/he2-32-44.m4a", "m4a", 2]]) {
    const bytes = fixture(path);
    const expected = wavSamples((await sublime.convert(bytes, from, "wav")).bytes);
    const decoded = await decodeAll(blob(bytes));
    check(sameFloats(sixteen(decoded.channels), expected), `${path}: differs from convert's WAV once rounded`);
    const rate = path.includes("-32-") && from === "aac" ? 32000 : 44100;
    check(decoded.info.sampleRate === rate && decoded.info.channels === channels, `${path}: ${decoded.info.sampleRate} Hz, ${decoded.info.channels} channels`);
    check(decoded.summary.warnings.length === 0, `${path}: warnings ${JSON.stringify(decoded.summary.warnings)}`);
  }
  const info = await sublime.probeAudio(blob(fixture("aac/he2-32-44.m4a")));
  check(info.sampleRate === 44100 && info.channels === 2 && info.warnings.length === 0, `probe he2: ${JSON.stringify(info)}`);
  const plain = await decodeAll(blob(fixture("aac/lc-128-44-stereo.aac")));
  check(plain.summary.warnings.length === 0, `lc-128: warnings ${JSON.stringify(plain.summary.warnings)}`);
  // Opus: at 48 kHz from its pre-skip; an Ogg file's length exactly.
  const opus = await sublime.probeAudio(blob(fixture("containers/tone.opus")));
  const tone = await decodeAll(blob(fixture("containers/tone.opus")));
  check(opus.sampleRate === 48000 && opus.frames === tone.channels[0].length, `tone.opus: ${JSON.stringify(opus)} decoded ${tone.channels[0].length}`);
  // AAC in MPEG-TS and Matroska, and in an MP4 with video.
  for (const path of ["ts/aac.ts", "containers/h264-aac-srt.mkv", "mp4/h264-aac.mp4"]) {
    const decoded = await decodeAll(blob(fixture(path)));
    check(decoded.info.codec === "aac" && decoded.channels[0].length > 4096, `${path}: ${JSON.stringify(decoded.info)}`);
  }
}
for (const [path, codec] of [["containers/ac3-only.mka", "ac3"]]) {
  const error = await rejection(() => sublime.decodeAudio(blob(fixture(path)), { onChunk() {} }));
  check(error?.name === "AudioDecodeError" && error.code === "codec-unsupported" && error.codec === codec, `${path}: ${error?.code} ${error?.codec} ${error?.message}`);
  const info = await sublime.probeAudio(blob(fixture(path)));
  check(info.codec === codec && !info.decodable && info.sampleRate > 0, `probe ${path}: ${JSON.stringify(info)}`);
}

// --- probe ---
{
  const info = await sublime.probeAudio(blob(fixture("wav/pcm24-stereo.wav")));
  check(info.container === "wav" && info.codec === "pcm" && info.bitDepth === 24 && info.channels === 2 && !info.estimated, `probe wav: ${JSON.stringify(info)}`);
  const piped = await sublime.probeAudio(blob(fixture("flac/piped-unknown-length.flac")));
  check(piped.estimated && piped.duration > 0 && piped.frames === Math.round(piped.duration * piped.sampleRate), `probe piped flac: ${JSON.stringify(piped)}`);
  // ADTS: a short stream's frames are counted, so its length is exact;
  // a long one's is estimated from frames through the whole file, not
  // the first alone (a quiet start made it far off).
  for (const path of listing("aac", [".aac"])) {
    const bytes = fixture(path);
    const counted = await sublime.probeAudio(blob(bytes));
    const decoded = await decodeAll(blob(bytes));
    check(!counted.estimated && counted.frames === decoded.channels[0].length, `probe ${path}: ${JSON.stringify(counted)} decoded ${decoded.channels[0].length}`);
  }
  const rate = 22050;
  const tone = new Float32Array(rate * 40);
  let noise = 1;
  for (let index = rate * 2; index < tone.length; index += 1) {
    const time = index / rate;
    noise = (Math.imul(noise, 1664525) + 1013904223) >>> 0;
    tone[index] = 0.12 * [220, 331, 587, 1201, 3107].reduce((sum, pitch) => sum + Math.sin(time * pitch * 2 * Math.PI), 0) + (noise / 2 ** 32) * 0.2 - 0.1;
  }
  const long = await sublime.encodeAudio(tone, { sampleRate: rate, channels: 1 }, "aac");
  let frames = 0;
  for (let at = 0; at + 7 <= long.bytes.length; at += ((long.bytes[at + 3] & 3) << 11) | (long.bytes[at + 4] << 3) | (long.bytes[at + 5] >> 5)) {
    frames += ((long.bytes[at + 6] & 3) + 1) * 1024;
  }
  // Matroska's Duration is not the packets' frames: an estimate.
  const matroska = await sublime.probeAudio(blob(fixture("aac/ffmpeg-32-44-mono.mka")));
  const matroskaFrames = (await decodeAll(blob(fixture("aac/ffmpeg-32-44-mono.mka")))).channels[0].length;
  check(matroska.estimated && matroska.frames !== matroskaFrames && Math.abs(matroska.frames - matroskaFrames) <= 2048, `probe ffmpeg's AAC in Matroska: ${JSON.stringify(matroska)} decoded ${matroskaFrames}`);
  const guessed = await sublime.probeAudio(blob(long.bytes));
  check(long.bytes.length > 200000 && guessed.estimated && Math.abs(guessed.frames - frames) / frames < 0.03, `probe a long ADTS stream: ${JSON.stringify(guessed)} for ${frames} frames of ${long.bytes.length} bytes`);
}

// --- errors are named ---
{
  const notAudio = await rejection(() => sublime.probeAudio(blob(fixture("png/basi0g01.png"))));
  check(notAudio?.code === "not-audio", `png: ${notAudio?.code} ${notAudio?.message}`);
  const wave = fixture("wav/pcm16-stereo.wav");
  for (const options of [{ start: -1 }, { start: 2, end: 1 }, { start: 100 }, { start: "soon" }]) {
    const error = await rejection(() => sublime.decodeAudio(blob(wave), { ...options, onChunk() {} }));
    check(error?.code === "range-invalid", `${JSON.stringify(options)}: ${error?.code} ${error?.message}`);
  }
  const damaged = await rejection(() => sublime.decodeAudio(blob(wave.subarray(0, 30)), { onChunk() {} }));
  check(damaged?.code === "damaged", `a WAV cut short: ${damaged?.code} ${damaged?.message}`);
  // Leaving the loop early stops the decoding, and the module goes on.
  for await (const chunk of sublime.decodeAudio(blob(fixture("flac/level8.flac")), { chunkFrames: 100 })) {
    check(chunk.channels[0].length === 100, "the first chunk");
    break;
  }
}

// --- `info` settles before the first step, and the iterator still works ---
{
  const bytes = fixture("flac/level8.flac");
  const expected = await decodeAll(blob(bytes));
  // Awaited first, as wasm/README.md shows: it must not wait for `next()`.
  const decoding = sublime.decodeAudio(blob(bytes));
  const timeout = new Promise((resolve) => setTimeout(() => resolve("timed out"), 10_000));
  const info = await Promise.race([decoding.info, timeout]);
  check(info !== "timed out" && info.codec === "flac" && info.sampleRate === expected.info.sampleRate, `info before next(): ${JSON.stringify(info)}`);
  const chunks = [];
  for await (const chunk of decoding) {
    chunks.push(chunk);
  }
  const frames = chunks.reduce((sum, chunk) => sum + chunk.channels[0].length, 0);
  check(frames === expected.channels[0].length && chunks[0]?.frameOffset === 0, `after info: ${frames} of ${expected.channels[0].length} frames`);
  check(decoding.summary?.read > 0 && decoding.summary.codec === "flac", `the summary after info: ${JSON.stringify(decoding.summary)}`);
  // A file that is not audio: `info` says so with no step taken.
  const refused = sublime.decodeAudio(blob(fixture("png/basi0g01.png")));
  const why = await rejection(() => Promise.race([refused.info, timeout]));
  check(why?.code === "not-audio", `info of a PNG: ${why?.code} ${why?.message}`);
  const thrown = await rejection(() => refused.next());
  check(thrown?.code === "not-audio", `the first step of a PNG: ${thrown?.code}`);
  // A span that is none of the file's: described, then refused at the first step.
  const beyond = sublime.decodeAudio(blob(bytes), { start: 1e6 });
  const described = await Promise.race([beyond.info, timeout]);
  const range = await rejection(() => beyond.next());
  check(described?.codec === "flac" && range?.code === "range-invalid", `a span past the end: ${JSON.stringify(described)} ${range?.code}`);
  // Described and left: `return()` closes the reading. More than the
  // module holds open at once (64), so a leak would show.
  for (let index = 0; index < 70; index += 1) {
    const left = sublime.decodeAudio(blob(bytes));
    await left.info;
    await left.return();
  }
  const after = await decodeAll(blob(bytes));
  check(after.channels[0].length === expected.channels[0].length, "decoding goes on after 70 readings were described and left");
  // `onChunk` as before.
  let handed = 0;
  const summary = await sublime.decodeAudio(blob(bytes), { onChunk(chunk) { handed += chunk.channels[0].length; } });
  check(handed === expected.channels[0].length && summary.frames === handed, `onChunk: ${handed}, ${JSON.stringify(summary)}`);
  // A chunk's channels are views of one buffer, `chunk.buffer`: a
  // transfer list names it once (each channel's would name it twice).
  let moved = 0;
  let duplicate = null;
  for await (const chunk of sublime.decodeAudio(blob(bytes))) {
    check(chunk.channels.length === 2 && chunk.channels.every((channel) => channel.buffer === chunk.buffer), "a chunk's channels are views of chunk.buffer");
    if (!duplicate) {
      try {
        structuredClone(chunk.channels, { transfer: chunk.channels.map((channel) => channel.buffer) });
        duplicate = "no error";
      } catch (error) {
        duplicate = error.name;
      }
    }
    const frames = chunk.channels[0].length;
    const sent = structuredClone({ channels: chunk.channels }, { transfer: [chunk.buffer] });
    check(chunk.buffer.byteLength === 0 && sent.channels[1].length === frames && sent.channels[0].buffer === sent.channels[1].buffer, "a chunk moves with its buffer transferred once");
    moved += frames;
  }
  check(duplicate === "DataCloneError" && moved === expected.channels[0].length, `chunk.buffer: ${duplicate}, ${moved} frames moved`);
}

// --- MPEG audio Layer II and protected WMA: refused by codec, not as no audio ---
for (const [path, codec, container] of [
  ["refused/tone.mp2", "mp2", "mp2"],
  ["refused/id3-tone.mp2", "mp2", "mp2"],
  ["wma/made-encrypted.wma", "wma-drm", "asf"],
  ["ts/mpeg2-mp2.ts", "mp2", "mpegts"],
]) {
  const error = await rejection(() => sublime.decodeAudio(blob(fixture(path)), { onChunk() {} }));
  check(error?.name === "AudioDecodeError" && error.code === "codec-unsupported" && error.codec === codec, `${path}: ${error?.code} ${error?.codec} ${error?.message}`);
  const info = await sublime.probeAudio(blob(fixture(path)));
  check(info.codec === codec && info.container === container && !info.decodable && info.sampleRate > 0 && info.bitDepth === null, `probe ${path}: ${JSON.stringify(info)}`);
}

// --- a depth for lossless codecs only, frames with seconds ---
for (const [path, bitDepth] of [
  ["wav/pcm24-stereo.wav", 24],
  ["flac/stereo20.flac", 20],
  ["alac/24-48-stereo.m4a", 24],
  ["mp3/lame/cbr-128-44-joint.mp3", null],
  ["aac/fdk-24-16-mono.aac", null],
  ["aac/he2-32-44.m4a", null],
  ["vorbis/stereo-44k-q5.ogg", null],
  ["opus/ffmpeg-stereo.webm", null],
  ["wma/ffmpeg-v2-44100-2-128k.wma", null],
  ["containers/ac3-only.mka", null],
  ["ts/aac.ts", null],
]) {
  const info = await sublime.probeAudio(blob(fixture(path)));
  check(info.bitDepth === bitDepth, `${path}: bitDepth ${info.bitDepth}, not ${bitDepth}`);
  check((info.frames === null) === (info.duration === null), `${path}: frames ${info.frames}, duration ${info.duration}`);
  check(info.frames === null || Math.abs(info.frames - info.duration * info.sampleRate) <= 1, `${path}: ${info.frames} frames is not ${info.duration} s`);
}

// --- the threaded loader: the decoding runs on its worker ---
if (threaded) {
  const bytes = fixture("flac/level8.flac");
  const whole = await decodeAll(blob(bytes));
  // Calls made while a decoding is under way run between its steps.
  const decoding = sublime.decodeAudio(blob(bytes), { chunkFrames: 1000 });
  const first = await decoding.next();
  const formats = await sublime.formats();
  check(!first.done && formats.length > 10, "a call during a decoding");
  let frames = first.value.channels[0].length;
  for await (const chunk of decoding) {
    frames += chunk.channels[0].length;
  }
  check(frames === whole.channels[0].length, `the decoding after the call: ${frames} frames`);
  // A reader that is slow: chunks come no faster than they are taken,
  // and every one arrives.
  let taken = 0;
  for await (const chunk of sublime.decodeAudio(blob(bytes), { chunkFrames: 500 })) {
    taken += chunk.channels[0].length;
    await new Promise((resolve) => setTimeout(resolve, 1));
  }
  check(taken === whole.channels[0].length, `a slow reader took ${taken} frames`);
  // A crash during a decoding fails it by name, and the next works. Two
  // minutes of stereo: more than the worker sends ahead of the caller.
  const seconds = 120;
  const long = new Uint8Array(44 + 48000 * 4 * seconds);
  const header = new DataView(long.buffer);
  long.set(new TextEncoder().encode("RIFF"), 0);
  header.setUint32(4, long.length - 8, true);
  long.set(new TextEncoder().encode("WAVEfmt "), 8);
  [[16, 16, 4], [20, 1, 2], [22, 2, 2], [24, 48000, 4], [28, 192000, 4], [32, 4, 2], [34, 16, 2]].forEach(([at, value, size]) => (size === 4 ? header.setUint32(at, value, true) : header.setUint16(at, value, true)));
  long.set(new TextEncoder().encode("data"), 36);
  header.setUint32(40, long.length - 44, true);
  const doomed = sublime.decodeAudio(blob(long));
  await doomed.next();
  await sublime.crash("converter");
  const crashed = await rejection(async () => {
    for await (const chunk of doomed) {
      check(chunk.channels.length > 0, "a chunk after the crash");
    }
  });
  check(crashed?.name === "AudioDecodeError" && /crashed/.test(crashed.message), `a decoding when the worker crashed: ${crashed}`);
  const again = await decodeAll(blob(bytes));
  check(again.channels[0].length === whole.channels[0].length, "a decoding after the crash");
}

// --- the hostile corpus ends in an error or samples ---
for (const name of readdirSync("tests/fixtures/hostile").filter((name) => !name.endsWith(".txt"))) {
  const bytes = fixture(`hostile/${name}`);
  const error = await rejection(() => sublime.decodeAudio(blob(bytes), { onChunk() {} }));
  check(!error || error.name === "AudioDecodeError", `hostile ${name}: ${error}`);
}

// --- a long file, never held: a WAV of an hour made as it is read ---
{
  const rate = 48000;
  const channels = 2;
  const seconds = 3600;
  const dataBytes = rate * channels * 2 * seconds;
  const header = new Uint8Array(44);
  const view = new DataView(header.buffer);
  header.set(new TextEncoder().encode("RIFF"), 0);
  view.setUint32(4, 36 + dataBytes, true);
  header.set(new TextEncoder().encode("WAVEfmt "), 8);
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, channels, true);
  view.setUint32(24, rate, true);
  view.setUint32(28, rate * channels * 2, true);
  view.setUint16(32, channels * 2, true);
  view.setUint16(34, 16, true);
  header.set(new TextEncoder().encode("data"), 36);
  view.setUint32(40, dataBytes, true);
  // Sample n of each channel is (n * 7) % 65536 as a signed 16-bit value.
  const sampleAt = (frame) => ((frame * 7) % 65536) - 32768;
  const source = {
    size: 44 + dataBytes,
    read(offset, length) {
      const out = new Uint8Array(length);
      for (let index = 0; index < length; index += 1) {
        const at = offset + index;
        if (at < 44) {
          out[index] = header[at];
          continue;
        }
        const sample = Math.floor((at - 44) / 2);
        const value = sampleAt(Math.floor(sample / channels)) & 0xFFFF;
        out[index] = (at - 44) % 2 === 0 ? value & 0xFF : value >> 8;
      }
      return out;
    },
  };
  const info = await sublime.probeAudio(source);
  check(info.frames === rate * seconds && info.duration === seconds, `probe of the hour: ${JSON.stringify(info)}`);
  // A minute from the middle, sample-exact, reading only that minute.
  const from = rate * 1800 + 17;
  const to = from + rate * 60;
  let next = from;
  let right = true;
  const summary = await sublime.decodeAudio(source, {
    start: from / rate,
    end: to / rate,
    chunkFrames: 48000,
    onChunk(chunk) {
      right &&= chunk.frameOffset === next;
      const left = chunk.channels[0];
      for (let index = 0; index < left.length; index += 997) {
        right &&= left[index] === sampleAt(next + index) / 32768;
      }
      next += left.length;
    },
  });
  check(right && next === to, `a minute of the hour: up to ${next} of ${to}`);
  check(summary.read < rate * channels * 2 * 66 && summary.held <= 4 << 20, `the minute read ${summary.read} bytes, held ${summary.held}`);
  if (!threaded) {
    // The module's memory does not grow with the file.
    const before = sublime.exports.memory.buffer.byteLength;
    let frames = 0;
    const whole = await sublime.decodeAudio(source, {
      start: 0,
      end: 1200,
      onChunk(chunk) {
        frames += chunk.channels[0].length;
      },
    });
    const after = sublime.exports.memory.buffer.byteLength;
    check(frames === rate * 1200, `twenty minutes decoded: ${frames}`);
    check(whole.held <= 4 << 20, `twenty minutes held ${whole.held} bytes at once`);
    check(after - before <= 16 << 20, `the module's memory grew by ${after - before} bytes for twenty minutes`);
  }
}

// An audio track picked by its place among the audio tracks, and where
// the audio starts on the file's clock.
{
  const two = fixture("mp4/two-audio.mp4");
  const first = await decodeAll(blob(two));
  const again = await decodeAll(blob(two), { track: 0 });
  const second = await decodeAll(blob(two), { track: 1 });
  check(sameFloats(first.channels, again.channels), "track 0 is the first audio track");
  check(second.channels[0].length > 20000 && !sameFloats(first.channels, second.channels), `track 1 is the other tone (${second.channels[0].length} frames for ${first.channels[0].length})`);
  const none = await rejection(() => decodeAll(blob(two), { track: 2 }));
  check(none?.code === "range-invalid", `no third audio track (${none?.code})`);
  check(await rejection(() => decodeAll(blob(two), { track: -1 })) instanceof RangeError, "a track is counted from 0");
  const probed = await sublime.probeAudio(blob(two), { track: 1 });
  check(probed.codec === "aac" && probed.startOffsetUs === 0, "probeAudio of the second track");
  check((await sublime.probeAudio(blob(fixture("wav/pcm24-stereo.wav")))).startOffsetUs === 0, "a WAV starts at zero");
  check((await sublime.probeAudio(blob(fixture("containers/tone.opus")))).startOffsetUs === null, "an Ogg file's start is not known unread");
  // What openDemuxer says of the same track.
  for (const path of ["demux/phone.mov", "demux/h264-open.mp4", "mp4/audio-late.mp4", "demux/h264-fragmented.mp4"]) {
    const bytes = fixture(path);
    const info = await sublime.probeAudio(blob(bytes));
    const demuxer = await sublime.openDemuxer(blob(bytes));
    const audio = demuxer.tracks.find((track) => track.kind === "audio");
    check(info.startOffsetUs === audio.startUs, `${path}: startOffsetUs ${info.startOffsetUs} is the demuxer's startUs ${audio.startUs}`);
    demuxer.close();
  }
  check((await sublime.probeAudio(blob(fixture("demux/phone.mov")))).startOffsetUs === 202000, "the phone's sound starts late");
}

if (threaded) {
  sublime.close();
}
if (failures.length) {
  console.error(`decode (${threaded ? "threads" : modulePath}): ${failures.length} failure(s)\n  ` + failures.join("\n  "));
  process.exit(1);
}
console.log(`decode (${threaded ? "threads" : modulePath}): ${lossless.length} lossless files, ${mp3s} MP3s, ${codecFiles} AAC, ALAC, Vorbis and Opus files; passed`);
