// `remux` out of the containers that have no index (Matroska, WebM, Ogg,
// MPEG-TS, FLAC) and out of MP4, MOV, M4A and 3GP into those, under node:
// the file stays outside the module, is read through a slice at a time
// (an MP4 by its index, then its samples), and what comes out is held to
// `convert` of the same file with the same options, byte for byte, with
// its status, message, warnings and losses. Run from the repository root after
// scripts/check-wasm.sh has built the modules:
//   node wasm/remux.mjs <sublime.wasm>            (the plain loader)
//   node wasm/remux.mjs <sublime-threads.wasm> threads
// With SUBLIME_REMUX_LARGE=<dir> the files of that directory (mkv, webm,
// ogg, opus, ts; any size, a gigabyte and more) are copied too, each into
// MP4 or Matroska and into its own container, through `writeTo` and as a
// `Blob`: the two must agree (by SHA-256, the files are never held), the
// module's memory and the process's must stay far under the file's size,
// and the source must be read once a pass. `scripts/remux-large.sh` makes
// such files with ffmpeg and compares the result with the command line's.
import { createHash } from "node:crypto";
import { closeSync, openAsBlob, openSync, readdirSync, readFileSync, readSync, statSync } from "node:fs";
import { Sublime } from "./sublime.js";
import { SublimeThreads } from "./sublime-threads.js";

const [modulePath, mode] = process.argv.slice(2);
const threaded = mode === "threads";
const module = new Uint8Array(readFileSync(modulePath));
const sublime = threaded ? await SublimeThreads.load(module, { threads: 2 }) : await Sublime.load(module);
// With the audio family `convert` encodes FLAC into M4A as AAC (the audio
// pair) unless `codec: "copy"` (or `"flac"`) is asked; `remux` copies the
// FLAC frames in every build, as `convert` does with `codec: "copy"`.
const audioFamily = (await sublime.formats()).some((format) => format.id === "wav");
/** What `remux` is held to: `convert` asked to copy where it would encode. */
const asCopied = (from, to, options) => (audioFamily && from === "flac" && to === "m4a" ? { ...options, codec: "copy" } : options);
const failures = [];
const check = (condition, what) => {
  if (!condition && failures.length < 40) {
    failures.push(what);
  }
};
const same = (left, right) => left.length === right.length && Buffer.compare(left, right) === 0;
const formatOf = (name) => ({
  mkv: "mkv", mka: "mkv", webm: "webm", ogg: "ogg", oga: "ogg", ogv: "ogg", opus: "opus", ts: "ts", m2ts: "ts",
  flac: "flac", mp4: "mp4", mov: "mov", m4a: "m4a", "3gp": "3gp",
})[name.split(".").pop()];
/** MP4's family: a copy among these is planned by the index (`media.mjs`), not read through. */
const INDEXED = ["mp4", "mov", "m4a", "3gp"];
const planned = (from, to) => INDEXED.includes(from) && INDEXED.includes(to);
/** A source that counts what is read of it. */
const counting = (bytes) => {
  const source = {
    size: bytes.length,
    reads: 0,
    readBytes: 0,
    most: 0,
    read(offset, length) {
      source.reads += 1;
      source.readBytes += length;
      source.most = Math.max(source.most, length);
      return bytes.subarray(offset, offset + length);
    },
  };
  return source;
};
/** Everything `writeTo` writes, in order, as one array. */
const written = async (result, chunkBytes) => {
  const pieces = [];
  let expected = 0;
  let ordered = true;
  const total = await result.writeTo((bytes, position) => {
    ordered &&= position === expected;
    expected += bytes.length;
    pieces.push(bytes.slice());
  }, chunkBytes);
  const all = new Uint8Array(expected);
  let at = 0;
  for (const piece of pieces) {
    all.set(piece, at);
    at += piece.length;
  }
  return { all, ordered: ordered && total === expected };
};

const TARGETS = ["mkv", "webm", "ogg", "opus", "flac", "mp4", "mov", "m4a"];
const OPTIONS = [
  {},
  { "no-audio": true },
  { "no-video": true, "strip-metadata": true },
  { "audio-track": 2 },
  { noSubtitles: true },
  { dropUnsupported: true },
  { "drop-unsupported": true, noAudio: true },
  { start: 0.2, end: 0.9 },
  { layout: "fragmented", rotate: 90 },
  { layout: "faststart" },
];
const fixtures = [];
for (const directory of ["tests/fixtures/containers", "tests/fixtures/ts", "tests/fixtures/mp4", "tests/fixtures/flac"]) {
  for (const name of readdirSync(directory).sort()) {
    if (formatOf(name)) {
      fixtures.push({ name, from: formatOf(name), bytes: new Uint8Array(readFileSync(`${directory}/${name}`)) });
    }
  }
}

let refused = 0;
/** Holds one copy to the conversion: `how` says which way it was asked for. */
const hold = async (what, bytes, from, to, options, expected) => {
  // The file behind `read`: measured, then written by a second pass.
  const source = counting(bytes);
  const measured = await sublime.remux(source, from, to, options);
  const said = (result) => JSON.stringify([result.status, result.message, result.warnings, result.losses, result.error ?? null]);
  check(said(measured) === said(expected), `${what}: remux says ${said(measured)}, convert ${said(expected)}`);
  check(measured.blob === null && measured.pieces.length === 0, `${what}: a copy read through has no pieces to hand out`);
  const converted = expected.status.startsWith("converted");
  if (expected.error && measured.error && measured.error.code === "stream-unsupported") {
    refused += 1;
  }
  if (!converted) {
    check(measured.size === 0 && (await measured.writeTo(() => {})) === 0, `${what}: nothing is written of a copy that failed`);
    return false;
  }
  check(measured.size === expected.bytes.length, `${what}: the size measured is ${measured.size}, convert's ${expected.bytes.length}`);
  check(measured.read <= bytes.length, `${what}: the first pass read ${measured.read} bytes of ${bytes.length}`);
  const firstPass = source.readBytes;
  const { all, ordered } = await written(measured, 1000);
  check(ordered, `${what}: writeTo writes in order`);
  check(same(all, expected.bytes), `${what}: writeTo wrote ${all.length} bytes that are not convert's ${expected.bytes.length}`);
  // The first pass reads what it measures by (into Matroska, no
  // frame of an MP4 at all); the second reads what it writes.
  check(source.readBytes <= firstPass + bytes.length, `${what}: the second pass read more than the file`);
  // The file as a Blob: the copy is a Blob of pieces, every frame that
  // can be a slice of the source being one.
  for (const sliceBytes of [1, undefined]) {
    const blobbed = await sublime.remux(new Blob([bytes]), from, to, { ...options, sliceBytes });
    check(said(blobbed) === said(expected), `${what} (blob): remux says ${said(blobbed)}`);
    check(blobbed.blob !== null && blobbed.blob.size === expected.bytes.length && blobbed.size === expected.bytes.length, `${what} (blob): the blob's size`);
    if (blobbed.blob) {
      check(same(new Uint8Array(await blobbed.blob.arrayBuffer()), expected.bytes), `${what} (blob, slices from ${sliceBytes ?? "the default"}): the blob is not convert's bytes`);
    }
    if (sliceBytes === 1) {
      const again = await written(blobbed, 4096);
      check(again.ordered && same(again.all, expected.bytes), `${what} (blob): writeTo reads the blob back`);
      check(blobbed.rangeBytes <= blobbed.size && (blobbed.ranges > 0) === (blobbed.rangeBytes > 0), `${what} (blob): ${blobbed.ranges} slices of ${blobbed.rangeBytes} bytes`);
    }
  }
  // A Blob whose copy is left to `writeTo`: no Blob is made of it.
  const left = await sublime.remux(new Blob([bytes]), from, to, { ...options, blob: false });
  check(left.blob === null && left.size === expected.bytes.length && left.ranges === 0, `${what} (blob: false): measured, not made`);
  const streamed = await written(left, 3000);
  check(streamed.ordered && same(streamed.all, expected.bytes), `${what} (blob: false): writeTo's bytes`);
  return true;
};

// --- every fixture, into every container, with every option ---
// (`refused`: the copies refused for a stream the target cannot hold,
// with the error a caller reads, as convert gives it.)
let copies = 0;
let refusals = 0;
let decoded = 0;
for (const { name, from, bytes } of fixtures) {
  for (const to of TARGETS) {
    if (planned(from, to)) {
      continue;
    }
    for (const options of OPTIONS) {
      const expected = await sublime.convert(bytes, from, to, asCopied(from, to, options));
      const what = `${name} -> ${to} ${JSON.stringify(options)}`;
      if (expected.status === "no-path") {
        const refused = await sublime.remux(counting(bytes), from, to, options);
        check(refused.status === "no-path" && refused.size === 0, `${what}: convert has no path and remux says ${refused.status}`);
        continue;
      }
      // Into FLAC, with the audio family, convert decodes the sound
      // (`converters::decode`) and copies only a FLAC track, which is
      // what remux makes: held to convert where both copy, and
      // otherwise remux makes nothing (M4A's sound too, by the audio
      // pair). A transport stream or a 3GP file into Ogg is planned
      // through its sound decoded (`converters::decode`, as the browser's
      // decodeAudio), which remux has no path for. Vorbis into M4A is
      // decoded and encoded as AAC, and with the audio family FLAC into
      // M4A is encoded as AAC by the audio pair: no copy either.
      const said = expected.message ?? "";
      const encodes = (text) => text.includes("encoded as AAC");
      const decodes = (from !== "flac" && to === "flac")
        || ((from === "ts" || from === "3gp") && to === "ogg")
        || said.includes("names no track")
        || said.includes("as the browser's decodeAudio decodes it")
        || (expected.losses ?? []).some(encodes)
        || encodes(said);
      if (decodes) {
        const copy = await sublime.remux(counting(bytes), from, to, options);
        if (copy.status.startsWith("converted") && expected.status.startsWith("converted")) {
          if (await hold(what, bytes, from, to, options, expected)) {
            copies += 1;
          }
        } else {
          check(!copy.status.startsWith("converted") && copy.size === 0, `${what}: convert decodes and remux says ${copy.status}`);
          decoded += 1;
        }
        continue;
      }
      if (await hold(what, bytes, from, to, options, expected)) {
        copies += 1;
      } else {
        refusals += 1;
      }
    }
  }
}
check(copies > 900, `${copies} copies were held to convert`);
check(refusals > 50, `${refusals} refusals were held to convert`);
check(refused > 50, `${refused} copies were refused for a stream the target cannot hold`);

// --- MP3 files and ADTS streams into the containers ---
// (With the audio family. Into M4A `convert` encodes an MP3 unless a
// copy is asked for; `remux` never encodes.)
if (audioFamily) {
  const has = (bytes, frame) => Buffer.from(bytes).includes(Buffer.from(frame));
  let sounds = 0;
  for (const name of ["mp3/lame/tagged.mp3", "mp3/lame/mpeg2-22-stereo.mp3", "aac/lc-128-44-stereo.aac", "aac/he2-24-48.aac"]) {
    const bytes = new Uint8Array(readFileSync(`tests/fixtures/${name}`));
    const from = name.split(".").pop();
    for (const to of ["mkv", "mp4", "mov", "m4a"]) {
      for (const options of [{}, { start: 0.2, end: 0.6 }, { "strip-metadata": true, layout: "fragmented" }]) {
        const what = `${name} -> ${to} ${JSON.stringify(options)}`;
        const wanted = await sublime.convert(bytes, from, to, from === "mp3" && to === "m4a" ? { ...options, codec: "copy" } : options);
        check(wanted.status.startsWith("converted"), `${what}: ${wanted.status} ${wanted.message}`);
        // 60 bytes of a frame near the file's end (past its tags, and one
        // of these runs crosses no frame's edge) lie in the copy as they are.
        const runs = [200, 270, 340, 410].map((back) => bytes.subarray(bytes.length - back, bytes.length - back + 60));
        check(options.end || runs.some((run) => has(wanted.bytes, run)), `${what}: the last frames`);
        const source = counting(bytes);
        const out = await sublime.remux(source, from, to, options);
        const said = (result) => JSON.stringify([result.status, result.warnings, result.losses]);
        // What the pair into M4A declares names the encoder it has too.
        check(said(out) === said(wanted), `${what}: remux says ${said(out)}, convert ${said(wanted)}`);
        const { all, ordered } = await written(out, 1000);
        check(ordered && same(all, wanted.bytes), `${what}: writeTo's bytes`);
        const blobbed = await sublime.remux(new Blob([bytes]), from, to, options);
        check(blobbed.blob && same(new Uint8Array(await blobbed.blob.arrayBuffer()), wanted.bytes), `${what}: the blob's bytes`);
        // The samples of the file, no more and no fewer (Matroska states
        // its length to the millisecond).
        if (!options.end) {
          const heard = await sublime.probeAudio(new Blob([wanted.bytes]));
          const original = await sublime.probeAudio(new Blob([bytes]));
          const slack = to === "mkv" ? original.sampleRate / 1000 : 0;
          check(Math.abs(heard.frames - original.frames) <= slack && heard.codec === original.codec, `${what}: ${heard.codec}, ${heard.frames} frames of ${original.frames}`);
        }
        sounds += 1;
      }
    }
  }
  check(sounds === 48, `${sounds} copies of sound files`);
  const mp3 = new Uint8Array(readFileSync("tests/fixtures/mp3/lame/cbr-128-44-joint.mp3"));
  const encoded = await sublime.convert(mp3, "mp3", "m4a");
  check((await sublime.probeAudio(new Blob([encoded.bytes]))).codec === "aac", "mp3 -> m4a: AAC unless asked otherwise");
  const never = await sublime.remux(new Blob([mp3]), "mp3", "m4a", { codec: "aac" });
  check(never.status === "no-path" && never.message.includes("never encodes"), `remux mp3 -> m4a, codec aac: ${never.status} ${never.message}`);
}

// --- what is not copied this way says so ---
{
  const clip = new Uint8Array(readFileSync("tests/fixtures/mp4/h264-aac.mp4"));
  // Out of MP4 into Matroska and out of a FLAC file: read through, and
  // the frames are slices of the source.
  const out = await sublime.remux(new Blob([clip]), "mp4", "mkv", { sliceBytes: 1 });
  const wanted = await sublime.convert(clip, "mp4", "mkv");
  check(out.status === wanted.status && out.blob && same(new Uint8Array(await out.blob.arrayBuffer()), wanted.bytes), `mp4 -> mkv: ${out.status} ${out.message}`);
  check(out.ranges > 0 && out.rangeBytes > clip.length / 2, `mp4 -> mkv: ${out.ranges} slices of ${out.rangeBytes} bytes`);
  const flac = new Uint8Array(readFileSync("tests/fixtures/containers/cover.flac"));
  for (const to of ["ogg", "mkv", "m4a"]) {
    const fromFlac = await sublime.remux(new Blob([flac]), "flac", to, { sliceBytes: 1 });
    const flacWanted = await sublime.convert(flac, "flac", to, asCopied("flac", to, {}));
    check(fromFlac.status === flacWanted.status && fromFlac.blob && same(new Uint8Array(await fromFlac.blob.arrayBuffer()), flacWanted.bytes), `flac -> ${to}: ${fromFlac.status} ${fromFlac.message}`);
    check((to === "ogg") === (fromFlac.ranges === 0), `flac -> ${to}: ${fromFlac.ranges} slices`);
  }
  // `codec` into M4A: the same answer whichever module, or a refusal
  // that says why.
  const asked = async (codec) => sublime.convert(flac, "flac", "m4a", { codec });
  const hasFlac = (bytes) => Buffer.from(bytes).includes(Buffer.from("dfLa"));
  for (const codec of ["copy", "flac"]) {
    const made = await asked(codec);
    check(made.status.startsWith("converted") && hasFlac(made.bytes), `flac -> m4a, codec ${codec}: ${made.status} ${made.message}`);
  }
  const aac = await asked("aac");
  if (audioFamily) {
    check(aac.status === "converted-with-loss" && !hasFlac(aac.bytes), `flac -> m4a, codec aac: ${aac.status} ${aac.message}`);
  } else {
    check(aac.status === "no-path" && aac.message.includes("no AAC encoder"), `flac -> m4a, codec aac without the encoder: ${aac.status} ${aac.message}`);
  }
  const remuxAac = await sublime.remux(new Blob([flac]), "flac", "m4a", { codec: "aac" });
  check(remuxAac.status === "no-path" && remuxAac.message.length > 0, `remux flac -> m4a, codec aac: ${remuxAac.status} ${remuxAac.message}`);
  const noTs = await sublime.remux(new Blob([clip]), "mp4", "ts");
  check(noTs.status === "no-path", `nothing writes MPEG-TS: ${noTs.status}`);
  const picture = await sublime.remux(new Blob([clip]), "mkv", "png");
  check(picture.status === "no-path", `a copy into a picture has no path: ${picture.status}`);
  const unknown = await sublime.remux(new Blob([clip]), "mkv", "nothing");
  check(unknown.status === "unknown-format", `an unknown format: ${unknown.status}`);
  const badOption = await sublime.remux(new Blob([clip]), "mkv", "mp4", { rotate: 45 });
  check(badOption.status === "failed", `a turn of 45 degrees is refused: ${badOption.status}`);
  const unused = await sublime.remux(new Blob([fixtures[0].bytes]), fixtures[0].from, "mkv", { quality: 5 });
  check(unused.warnings.some((warning) => warning.includes("has no effect")), `an option that does nothing is warned of: ${JSON.stringify(unused.warnings)}`);
}

// --- hostile and damaged files end as they end whole ---
let hostile = 0;
for (const directory of ["tests/fixtures/hostile", "tests/fixtures/ts/hostile"]) {
  for (const name of readdirSync(directory).sort()) {
    const from = formatOf(name);
    if (!from) {
      continue;
    }
    const bytes = new Uint8Array(readFileSync(`${directory}/${name}`));
    for (const to of INDEXED.includes(from) ? ["mkv", "ogg"] : ["mkv", "mp4"]) {
      const expected = await sublime.convert(bytes, from, to);
      if (expected.status === "no-path" || expected.crashed) {
        continue;
      }
      const source = counting(bytes);
      const out = await sublime.remux(source, from, to);
      check(!out.crashed && out.status === expected.status && out.message === expected.message, `${name} -> ${to}: remux ${out.status} (${out.message}), convert ${expected.status} (${expected.message})`);
      // However it ends, it ends: no more is read than a few times the file.
      check(source.readBytes <= 4 * bytes.length + (8 << 20), `${name} -> ${to}: ${source.readBytes} bytes were read of a file of ${bytes.length}`);
      if (out.status.startsWith("converted")) {
        const { all } = await written(out);
        check(same(all, expected.bytes), `${name} -> ${to}: the bytes`);
      }
      hostile += 1;
    }
  }
}
check(hostile > 60, `${hostile} hostile files were copied`);
for (const { name, from, bytes } of fixtures) {
  const to = from === "ogg" || from === "opus" || INDEXED.includes(from) ? "mkv" : "mp4";
  for (const length of [1, 40, Math.floor(bytes.length / 3), bytes.length - 7]) {
    const cut = bytes.slice(0, length);
    const expected = await sublime.convert(cut, from, to);
    const out = await sublime.remux(new Blob([cut]), from, to);
    check(out.status === expected.status && out.message === expected.message, `${name} cut to ${length} -> ${to}: remux ${out.status} (${out.message}), convert ${expected.status} (${expected.message})`);
    if (out.blob) {
      check(same(new Uint8Array(await out.blob.arrayBuffer()), expected.bytes), `${name} cut to ${length} -> ${to}: the bytes`);
    }
  }
}

// --- a file of several slices: read once, a slice at a time ---
// Each fixture end to end with itself until it is three slices long (a
// second header is more of the same file, a second Ogg stream a chained
// link): whatever convert makes of that, remux makes the same, and reads
// the file once a pass in slices of four megabytes.
const SLICE = 4 << 20;
const memory = () => (threaded ? 0 : sublime.exports.memory.buffer.byteLength);
for (const [name, to, options] of [
  ["vp8-opus.webm", "mp4", {}],
  ["h264-aac-srt.mkv", "mkv", { start: 1, end: 400 }],
  ["hevc-flac.mkv", "mov", {}],
  ["tone-vorbis.ogg", "mkv", {}],
  ["opusenc.opus", "m4a", {}],
  ["h264-aac.ts", "mp4", {}],
  ["h264-bframes-mp3.ts", "mkv", { "no-audio": true }],
]) {
  const { from, bytes: once } = fixtures.find((fixture) => fixture.name === name);
  const repeats = Math.ceil((3 * SLICE + 100_000) / once.length);
  const long = new Uint8Array(once.length * repeats);
  for (let index = 0; index < repeats; index += 1) {
    long.set(once, index * once.length);
  }
  const what = `${name} ${repeats} times over -> ${to}`;
  const expected = await sublime.convert(long, from, to, options);
  const before = memory();
  const source = counting(long);
  const out = await sublime.remux(source, from, to, options);
  check(out.status === expected.status && out.message === expected.message, `${what}: remux ${out.status} (${out.message}), convert ${expected.status} (${expected.message})`);
  if (!out.status.startsWith("converted")) {
    continue;
  }
  check(source.readBytes <= long.length && source.readBytes === out.read, `${what}: ${source.readBytes} bytes read of ${long.length}, the module says ${out.read}`);
  check(source.most <= SLICE && source.reads >= 3, `${what}: read in ${source.reads} reads of at most ${source.most} bytes`);
  check(out.held <= 2 * SLICE + (1 << 20), `${what}: the module held ${out.held} bytes of the source at once`);
  const { all, ordered } = await written(out);
  check(ordered && same(all, expected.bytes), `${what}: writeTo's bytes`);
  check(source.readBytes <= 2 * long.length, `${what}: two passes read ${source.readBytes} bytes of ${long.length}`);
  // The module's memory grew by the slices in hand and what a round
  // makes, not by the file (convert, before, held it twice over).
  check(memory() <= before + (1 << 20), `${what}: the module's memory grew from ${before} to ${memory()}`);
  // From a Blob the reads through are blocks of 4 MiB, each read with
  // `arrayBuffer()` (never a BYOB reader of its stream, which in Chrome
  // was seen to never settle), the next block read ahead: as many reads
  // as blocks of the file, and a few for its start and the rounds' ends.
  {
    const blob = new Blob([long]);
    let buffers = 0;
    let streams = 0;
    let bytesRead = 0;
    blob.slice = (...range) => {
      const slice = Blob.prototype.slice.apply(blob, range);
      slice.arrayBuffer = () => {
        buffers += 1;
        bytesRead += slice.size;
        return Blob.prototype.arrayBuffer.call(slice);
      };
      slice.stream = () => {
        streams += 1;
        return Blob.prototype.stream.call(slice);
      };
      return slice;
    };
    const blobbed = await sublime.remux(blob, from, to, options);
    check(blobbed.blob && same(new Uint8Array(await blobbed.blob.arrayBuffer()), expected.bytes), `${what}: the blob's bytes`);
    const blocks = Math.ceil(long.length / SLICE);
    check(streams === 0 && buffers >= 3 && buffers <= blocks + 8, `${what}: ${buffers} reads of ${blocks} blocks, ${streams} streams`);
    check(bytesRead <= long.length + 2 * SLICE, `${what}: ${bytesRead} bytes read of ${long.length}`);
  }
  // What the file holds is told from its start.
  const probed = counting(long);
  const described = await sublime.probe(probed);
  check(described.tracks.length > 0 && probed.readBytes < long.length / 3, `${what}: probe read ${probed.readBytes} bytes of ${long.length}`);
}

// --- an MP4 and a FLAC file of several slices ---
// An MP4 made of a WebM fixture end to end (its index after the media,
// as a copy across families writes it), read by its index and then its
// samples; and a FLAC file of two minutes of tone and hiss, read through.
// Each is held to convert, and the module holds two slices of it at most.
{
  const webm = fixtures.find((fixture) => fixture.name === "vp8-opus.webm").bytes;
  const repeats = Math.ceil((3 * SLICE + 100_000) / webm.length);
  const longWebm = new Uint8Array(webm.length * repeats);
  for (let index = 0; index < repeats; index += 1) {
    longWebm.set(webm, index * webm.length);
  }
  const mp4 = (await sublime.convert(longWebm, "webm", "mp4")).bytes;
  const rate = 44_100;
  const frames = rate * 120;
  const wav = new Uint8Array(44 + frames * 4);
  const header = new DataView(wav.buffer);
  wav.set(new TextEncoder().encode("RIFF"), 0);
  header.setUint32(4, 36 + frames * 4, true);
  wav.set(new TextEncoder().encode("WAVEfmt "), 8);
  header.setUint32(16, 16, true);
  header.setUint16(20, 1, true);
  header.setUint16(22, 2, true);
  header.setUint32(24, rate, true);
  header.setUint32(28, rate * 4, true);
  header.setUint16(32, 4, true);
  header.setUint16(34, 16, true);
  wav.set(new TextEncoder().encode("data"), 36);
  header.setUint32(40, frames * 4, true);
  let noise = 0x12345678;
  for (let frame = 0; frame < frames; frame += 1) {
    for (let channel = 0; channel < 2; channel += 1) {
      noise ^= noise << 13;
      noise ^= noise >>> 17;
      noise ^= noise << 5;
      const hiss = ((noise >>> 0) % 2001) - 1000;
      header.setInt16(44 + frame * 4 + channel * 2, Math.round(Math.sin(frame * 440 * 2 * Math.PI / rate) * 12_000 + hiss), true);
    }
  }
  const flac = (await sublime.convert(wav, "wav", "flac")).bytes;
  check(mp4.length > 3 * SLICE && flac.length > 3 * SLICE, `the long files: ${mp4.length} and ${flac.length} bytes`);
  for (const [bytes, from, to] of [
    [mp4, "mp4", "mkv"], [mp4, "mp4", "webm"], [mp4, "mp4", "opus"],
    [flac, "flac", "mkv"], [flac, "flac", "m4a"], [flac, "flac", "ogg"],
  ]) {
    const what = `a long ${from} (${bytes.length} bytes) -> ${to}`;
    const expected = await sublime.convert(bytes, from, to, asCopied(from, to, {}));
    const before = memory();
    const source = counting(bytes);
    const out = await sublime.remux(source, from, to);
    check(out.status === expected.status && out.message === expected.message, `${what}: remux ${out.status} (${out.message}), convert ${expected.status}`);
    if (!out.status.startsWith("converted")) {
      continue;
    }
    const firstPass = source.readBytes;
    check(firstPass <= bytes.length + (1 << 20) && source.most <= SLICE, `${what}: ${firstPass} bytes read in reads of at most ${source.most}`);
    check(out.held <= 2 * SLICE + (1 << 20), `${what}: the module held ${out.held} bytes of the source at once`);
    const { all, ordered } = await written(out);
    check(ordered && same(all, expected.bytes), `${what}: writeTo's bytes`);
    check(memory() <= before + (2 << 20), `${what}: the module's memory grew from ${before} to ${memory()}`);
    const blobbed = await sublime.remux(new Blob([bytes]), from, to, { sliceBytes: 1 });
    check(blobbed.blob && same(new Uint8Array(await blobbed.blob.arrayBuffer()), expected.bytes), `${what}: the blob's bytes`);
    check(to === "ogg" || to === "opus" || blobbed.rangeBytes > expected.bytes.length / 2, `${what}: ${blobbed.ranges} slices of ${blobbed.rangeBytes} bytes`);
    console.log(JSON.stringify({ long: from, to, bytes: bytes.length, output: out.size, read: firstPass, held: out.held, moduleGrew: memory() - before, slices: blobbed.ranges, sliceBytes: blobbed.rangeBytes }));
  }
  // A FLAC file cut into FLAC: to the sample (the edges encoded again
  // where the module has the codec, the frames between copied), read
  // from the start found by the seek, not from the file's start.
  {
    const what = `a long flac (${flac.length} bytes) cut from 61.25 s to 62.5 s`;
    const options = { start: 61.25, end: 62.5 };
    const expected = await sublime.convert(flac, "flac", "flac", options);
    const source = counting(flac);
    const out = await sublime.remux(source, "flac", "flac", options);
    const { all } = await written(out);
    check(out.status === expected.status && same(all, expected.bytes), `${what}: remux ${out.status} (${out.message}), convert ${expected.status}`);
    const probed = await sublime.probeAudio(new Blob([all]));
    const decoded = audioFamily ? (await sublime.convert(all, "flac", "wav")).bytes : null;
    if (audioFamily) {
      check(probed.frames === Math.round(62.5 * rate) - Math.round(61.25 * rate) && decoded.length === 44 + probed.frames * 4, `${what}: ${probed.frames} frames`);
      // What the module asked for (the loader reads a block ahead of it).
      check(out.read < flac.length / 3, `${what}: ${out.read} bytes read of ${flac.length} (${source.readBytes} by the loader)`);
      check(expected.warnings.some((warning) => warning.includes("cut to the sample")), `${what}: ${JSON.stringify(expected.warnings)}`);
    }
  }
}

// --- the sound alone out of an MP4 reads the sound, not the pictures ---
// An MP4 of pictures of 70 KB and the sound's packets between them (made
// by the push muxer: the pictures are never decoded), copied into Ogg,
// Opus and Matroska without its picture: its index and its sound are
// read, by the index, not the 14 MB between.
{
  const mux = sublime.createMuxer("mp4", { layout: "faststart" });
  const video = mux.addTrack({ codec: "vp09.00.10.08", codedWidth: 64, codedHeight: 64 });
  const sound = mux.addTrack({ codec: "opus", sampleRate: 48000, numberOfChannels: 1 });
  for (let frame = 0; frame < 200; frame += 1) {
    const picture = new Uint8Array(70_000);
    picture.set([0x82, 0x49, 0x83, 0x42]);
    await mux.addChunk(video, picture, { timestamp: frame * 40_000, type: frame % 25 === 0 ? "key" : "delta" });
    for (let packet = 0; packet < 2; packet += 1) {
      const data = new Uint8Array(100);
      data[0] = 0xf8;
      await mux.addChunk(sound, data, { timestamp: frame * 40_000 + packet * 20_000, type: "key" });
    }
  }
  const film = (await mux.finish()).bytes;
  for (const to of ["ogg", "opus", "mkv"]) {
    const what = `a film's mp4 (${film.length} bytes) -> ${to}, the sound alone`;
    const source = counting(film);
    const out = await sublime.remux(source, "mp4", to, { noVideo: true });
    const expected = await sublime.convert(film, "mp4", to, { noVideo: true });
    const { all } = await written(out);
    check(out.status === expected.status && same(all, expected.bytes), `${what}: remux ${out.status} (${out.message}), convert ${expected.status}`);
    // The first pass: the index and 40 KB of sound, not the pictures.
    check(out.read < film.length / 20, `${what}: ${out.read} bytes read`);
  }
}

// --- two copies at once take turns ---
{
  const first = fixtures.find((fixture) => fixture.name === "vp8-opus.webm");
  const second = fixtures.find((fixture) => fixture.name === "h264-aac.ts");
  const [one, two, described] = await Promise.all([
    sublime.remux(new Blob([first.bytes]), "webm", "mp4"),
    sublime.remux(counting(second.bytes), "ts", "mkv"),
    sublime.probe(new Blob([first.bytes])),
  ]);
  const wanted = [await sublime.convert(first.bytes, "webm", "mp4"), await sublime.convert(second.bytes, "ts", "mkv")];
  check(same(new Uint8Array(await one.blob.arrayBuffer()), wanted[0].bytes), "two copies at once: the first's bytes");
  // Both written at once, each by its own second pass.
  const [alone, other] = await Promise.all([written(two), written(two, 512)]);
  check(same(alone.all, wanted[1].bytes) && same(other.all, wanted[1].bytes), "two copies at once: the second's bytes, written twice");
  check(described.tracks.length === 2, "a probe between two copies");
}

// --- large files, when a directory of them is given ---
const large = process.env.SUBLIME_REMUX_LARGE;
if (large) {
  const megabytes = (bytes) => `${(bytes / (1 << 20)).toFixed(1)} MB`;
  /** A file on disk as `remux` takes one: read where it lies. */
  const onDisk = (path) => {
    const descriptor = openSync(path, "r");
    const source = {
      size: statSync(path).size,
      readBytes: 0,
      read(offset, length) {
        const bytes = new Uint8Array(length);
        let done = 0;
        while (done < length) {
          const count = readSync(descriptor, bytes, done, length - done, offset + done);
          if (count === 0) {
            break;
          }
          done += count;
        }
        source.readBytes += done;
        return bytes.subarray(0, done);
      },
      close: () => closeSync(descriptor),
    };
    return source;
  };
  for (const name of readdirSync(large).sort()) {
    const from = formatOf(name);
    if (!from) {
      continue;
    }
    const path = `${large}/${name}`;
    const targets = { mkv: ["mp4", "webm", "mkv"], webm: ["mp4", "mkv"], ogg: ["m4a", "mkv", "ogg"], opus: ["m4a", "mkv"], ts: ["mp4", "mkv"] }[from];
    for (const to of targets) {
      const what = `${name} -> ${to}`;
      const source = onDisk(path);
      globalThis.gc?.();
      const residentBefore = process.memoryUsage().rss;
      const moduleBefore = memory();
      let resident = residentBefore;
      const started = performance.now();
      const out = await sublime.remux(source, from, to);
      const scanned = performance.now();
      if (!out.status.startsWith("converted")) {
        console.log(`${what}: ${out.status} (${out.message})`);
        source.close();
        continue;
      }
      const hash = createHash("sha256");
      const total = await out.writeTo((bytes) => {
        hash.update(bytes);
        resident = Math.max(resident, process.memoryUsage().rss);
      });
      const wrote = performance.now();
      const digest = hash.digest("hex");
      check(total === out.size, `${what}: ${total} bytes written of ${out.size}`);
      check(source.readBytes <= 2 * source.size, `${what}: ${source.readBytes} bytes read of ${source.size}`);
      check(out.held <= 2 * SLICE + (1 << 20) || out.held < source.size / 8, `${what}: the module held ${out.held} bytes of the source`);
      // The process and the module grew by an index, not by the file.
      const grew = resident - residentBefore;
      const moduleGrew = memory() - moduleBefore;
      if (source.size > 256 << 20) {
        check(grew < source.size / 4 && grew < 400 << 20, `${what}: the process grew by ${megabytes(grew)} for a file of ${megabytes(source.size)}`);
        check(moduleGrew < source.size / 8, `${what}: the module's memory grew by ${megabytes(moduleGrew)}`);
      }
      source.close();
      // The same file as a Blob that lies on disk: a Blob of pieces.
      const blobStarted = performance.now();
      const blobbed = await sublime.remux(await openAsBlob(path), from, to);
      const blobMade = performance.now();
      const blobHash = createHash("sha256");
      let blobTotal = 0;
      if (blobbed.blob) {
        for await (const chunk of blobbed.blob.stream()) {
          blobHash.update(chunk);
          blobTotal += chunk.length;
        }
      }
      check(blobTotal === out.size && blobHash.digest("hex") === digest, `${what}: the blob (${blobTotal} bytes) is not what writeTo wrote (${out.size})`);
      console.log(JSON.stringify({
        file: name,
        to,
        loader: threaded ? "threads" : "plain",
        megabytes: Number((source.size / (1 << 20)).toFixed(1)),
        output: out.size,
        sha256: digest,
        scanMs: Math.round(scanned - started),
        writeMs: Math.round(wrote - scanned),
        blobMs: Math.round(blobMade - blobStarted),
        readBytes: source.readBytes,
        heldBytes: out.held,
        moduleGrew,
        moduleMemory: memory(),
        processGrew: grew,
        warnings: out.warnings.length,
        losses: out.losses.length,
      }));
    }
  }
}

if (threaded) {
  sublime.close();
}
if (failures.length > 0) {
  console.error(failures.join("\n"));
  process.exit(1);
}
console.log(`remux by slices (${threaded ? "threaded loader" : "plain loader"}): ok, ${copies} copies, ${refusals} refusals, ${hostile} hostile`);
