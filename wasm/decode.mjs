// `decodeAudio` and `probeAudio` through the module under node: every WAV,
// AIFF, FLAC and MP3 fixture decodes to what `convert` writes as a WAV
// (bit for bit at full scale; an MP3 once rounded to the 16 bits
// `convert` writes), chunks are the size asked for and follow one another,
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
for (const [path, codec] of [["mp4/alac.m4a", "alac"], ["mp4/aac-tags-cover.m4a", "aac"], ["containers/tone.opus", "opus"]]) {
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
  check(piped.frames === null && piped.estimated && piped.duration > 0, `probe piped flac: ${JSON.stringify(piped)}`);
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

if (threaded) {
  sublime.close();
}
if (failures.length) {
  console.error(`decode (${threaded ? "threads" : modulePath}): ${failures.length} failure(s)\n  ` + failures.join("\n  "));
  process.exit(1);
}
console.log(`decode (${threaded ? "threads" : modulePath}): ${lossless.length} lossless files, ${mp3s} MP3s; passed`);
