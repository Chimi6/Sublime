// `openDemuxer` under node: every fixture of tests/fixtures/demux against
// what ffprobe and ffmpeg's trace of each packet's headers say of it
// (`<name>.expected`, by scripts/gen-demux-fixtures.sh): every sample's
// times, size and place, its flags as far as each level checks them, and
// its bytes as `read` hands them out; the descriptions; the errors; files
// cut short; and the files that must fail cleanly. Run from the repository
// root after scripts/check-wasm.sh has built the modules:
//   node wasm/demux.mjs <sublime.wasm>            (the plain loader)
//   node wasm/demux.mjs <sublime-threads.wasm> threads
// With SUBLIME_DEMUX_LARGE=<file> that file (any size) is opened too and
// timed: its index, its flags at each level, its packets read, and the
// memory all of it takes. `DOCS/benchmarks/demux.md` has such a run.
import { closeSync, openAsBlob, openSync, readdirSync, readFileSync, readSync, statSync } from "node:fs";
import { Sublime } from "./sublime.js";
import { SublimeThreads } from "./sublime-threads.js";

const [modulePath, mode] = process.argv.slice(2);
const threaded = mode === "threads";
const module = new Uint8Array(readFileSync(modulePath));
const sublime = threaded ? await SublimeThreads.load(module, { threads: 2 }) : await Sublime.load(module);
const failures = [];
const check = (condition, what) => {
  if (!condition && failures.length < 40) {
    failures.push(what);
  }
};
const same = (left, right) => left.length === right.length && Buffer.compare(left, right) === 0;
/** A source that counts what is read of it. */
const counting = (bytes) => {
  const source = {
    size: bytes.length,
    reads: 0,
    readBytes: 0,
    read(offset, length) {
      source.reads += 1;
      source.readBytes += length;
      return bytes.subarray(offset, offset + length);
    },
  };
  return source;
};
const rejection = async (work) => {
  try {
    await work();
  } catch (error) {
    return error;
  }
  return null;
};

const directory = "tests/fixtures/demux";
const expectedOf = (name) => {
  const streams = [];
  for (const line of readFileSync(`${directory}/${name.replace(/\.\w+$/, ".expected")}`, "utf8").trim().split("\n")) {
    const fields = line.split(" ");
    if (fields[0] === "stream") {
      streams.push({ kind: fields[2], codec: fields[3], timescale: Number(fields[4]), rows: [] });
    } else {
      const [pts, dts, duration, size, position] = fields.slice(0, 5).map(Number);
      streams.at(-1).rows.push({ pts, dts, duration, size, position, key: fields[5] === "K", flags: fields[6] === "-" ? null : Number(fields[6]) });
    }
  }
  return streams;
};

const names = readdirSync(directory).filter((name) => /\.(mp4|mov)$/.test(name)).sort();
check(names.length === 8, `the fixtures are all here (${names.length})`);
for (const name of names) {
  const bytes = new Uint8Array(readFileSync(`${directory}/${name}`));
  const streams = expectedOf(name);
  for (const how of ["read", "blob"]) {
    const source = how === "read" ? counting(bytes) : new Blob([bytes]);
    const progress = [];
    const demuxer = await sublime.openDemuxer(source, { onIndexProgress: (read, total) => progress.push([read, total]) });
    const what = `${name} (${how})`;
    check(progress.length > 0 && progress.at(-1)[0] === bytes.length && progress.at(-1)[1] === bytes.length, `${what}: progress ends at the file's length`);
    check(progress.every(([read], at) => at === 0 || read >= progress[at - 1][0]), `${what}: progress never goes back`);
    check(demuxer.tracks.length === streams.length, `${what}: ${demuxer.tracks.length} tracks`);
    check(demuxer.warnings.length === 0, `${what}: no warnings`);
    if (how === "read") {
      // Only the index was read: far less than the file where the file
      // is mostly media (these are tiny; the large run says more).
      check(source.readBytes <= bytes.length + 16384, `${what}: ${source.readBytes} bytes read to open`);
    }
    for (const [at, stream] of streams.entries()) {
      const track = demuxer.tracks[at];
      check(track.kind === stream.kind && track.codec === stream.codec, `${what}: track ${at} is ${track.kind} ${track.codec}`);
      check(track.timescale === stream.timescale && track.sampleCount === stream.rows.length, `${what}: track ${at} counts`);
      check(track.keyframeCount === stream.rows.filter((row) => row.key).length, `${what}: track ${at} key samples`);
      check(track.description === null || track.description instanceof Uint8Array, `${what}: a description of bytes`);
      // What the container says.
      const plain = await demuxer.index(track.id, { flags: "container" });
      check(plain.flagsFrom === "container" && plain.count === stream.rows.length, `${what}: the container's index`);
      check(plain === await demuxer.index(track.id, { flags: "container" }), `${what}: the same index twice`);
      let agree = true;
      for (const [sample, row] of stream.rows.entries()) {
        agree &&= plain.dts[sample] === row.dts && plain.dts[sample] + plain.ptsOffset[sample] === row.pts
          && plain.duration[sample] === row.duration && plain.size[sample] === row.size && plain.offset[sample] === row.position
          && ((plain.flags[sample] & 3) !== 0) === row.key;
      }
      check(agree, `${what}: track ${at} is where and when ffprobe says`);
      check(plain.offset instanceof Float64Array && plain.dts instanceof Float64Array && plain.size instanceof Uint32Array
        && plain.ptsOffset instanceof Int32Array && plain.duration instanceof Uint32Array && plain.flags instanceof Uint8Array
        && plain.keyframes instanceof Uint32Array, `${what}: typed arrays`);
      for (let sample = 1; sample < plain.count; sample += 1) {
        agree &&= plain.dts[sample] > plain.dts[sample - 1];
      }
      check(agree, `${what}: decode times rise`);
      // The key samples read (the default), then every sample.
      const keys = await demuxer.index(track.id);
      check(keys.flagsFrom === "keys", `${what}: flags from the keys`);
      const every = await demuxer.index(track.id, { flags: "all" });
      check(every.flagsFrom === "all" && every === await demuxer.index(track.id), `${what}: an index checked further serves the lesser asks`);
      if (stream.rows[0].flags !== null) {
        const wanted = stream.rows.map((row) => row.flags);
        check(same(Buffer.from(keys.flags.map((flags) => flags & 3)), Buffer.from(wanted.map((flags) => flags & 3))), `${what}: key flags`);
        check(same(Buffer.from(every.flags), Buffer.from(wanted)), `${what}: every flag (${[...every.flags]} for ${wanted})`);
        const sync = wanted.flatMap((flags, sample) => (flags & 1 ? [sample] : []));
        check(same(Buffer.from(every.keyframes), Buffer.from(sync)), `${what}: keyframes are the sync samples`);
      } else {
        check(every.flags.every((flags) => flags === 1) && every.keyframes.length === every.count, `${what}: every audio packet is a key`);
      }
      // The packets, all at once and a few at a time.
      const packets = await demuxer.read(track.id, 0, plain.count + 5);
      check(packets.length === plain.count, `${what}: ${packets.length} packets`);
      let whole = true;
      for (const [sample, packet] of packets.entries()) {
        const row = stream.rows[sample];
        whole &&= packet.sample === sample && same(packet.data, bytes.subarray(row.position, row.position + row.size))
          && packet.data.byteOffset === 0 && packet.data.buffer.byteLength === packet.data.length;
      }
      check(whole, `${what}: track ${at}'s packets are the file's bytes, each in a buffer of its own`);
      const some = await demuxer.read(track.id, 3, 4);
      check(some.length === 4 && some[0].sample === 3 && same(some[3].data, packets[6].data), `${what}: packets 3 to 6`);
      check((await demuxer.read(track.id, plain.count, 2)).length === 0, `${what}: nothing past the end`);
      // An index that was transferred away is made again.
      structuredClone(every.size, { transfer: [every.size.buffer] });
      const again = await demuxer.index(track.id, { flags: "all" });
      check(again !== every && again.size.length === plain.count && same(Buffer.from(again.flags), Buffer.from(every.flags)), `${what}: an index given away is made again`);
    }
    check(await rejection(() => demuxer.index(99)) instanceof RangeError, `${what}: no track 99`);
    check(await rejection(() => demuxer.index(demuxer.tracks[0].id, { flags: "some" })) instanceof TypeError, `${what}: flags named`);
    demuxer.close();
    demuxer.close();
    const closed = await rejection(() => demuxer.read(demuxer.tracks[0].id, 0, 1));
    check(closed?.name === "DemuxError", `${what}: closed`);
  }
}

// The descriptions.
const opened = async (name) => sublime.openDemuxer(new Blob([readFileSync(`${directory}/${name}`)]));
{
  const demuxer = await opened("h264-open.mp4");
  const [video, audio] = demuxer.tracks;
  check(demuxer.container === "mp4" && demuxer.brand === "isom" && !demuxer.fragmented && demuxer.indexAtFront, "h264-open: the file");
  check(demuxer.duration === 3 && demuxer.creationTime === null, "h264-open: length and date");
  check(video.codecString === "avc1.64000a" && video.description[0] === 1 && video.description[1] === 0x64, "h264-open: codec string and avcC");
  check(video.codedWidth === 64 && video.displayWidth === 64 && video.displayHeight === 64 && video.pixelAspect.join(":") === "1:1", "h264-open: sizes");
  check(video.rotation === 0 && video.flip === false && !("matrix" in video), "h264-open: upright");
  check(video.frameRate.num === 12 && video.frameRate.den === 1 && !video.vfr && video.minFrameTicks === 1024, "h264-open: frame rate");
  check(video.profile === "High" && video.level === 1 && video.bitDepth === 8 && video.chroma === "420" && !video.interlaced, "h264-open: profile");
  check(video.colour === null && video.hdr === null && video.hasBFrames && !video.closedGops && video.maxReorder === 2, "h264-open: colour and groups");
  check(video.edits.length === 1 && video.edits[0].mediaTicks === 2048 && video.edits[0].durationTicks === 36864 && video.edits[0].rate === 1, "h264-open: edits");
  check(video.startUs === 0 && video.enabled && video.durationTicks === 36864 && video.bitrate > 0 && video.name === "VideoHandler", "h264-open: the rest");
  check(audio.codecString === "mp4a.40.2" && audio.sampleRate === 22050 && audio.channels === 1 && audio.encoderDelay === 1024 && audio.padding === 0, "h264-open: sound");
  const index = await demuxer.index(video.id);
  check(index.startTicks === 2048 && index.presentedTicks === 36864 && index.reorderDepth === 2 && index.timescale === 12288, "h264-open: the index's counts");
  check([...index.keyframes].join() === "0" && index.flags[10] === 2 && index.flags[11] === 4 && index.flags[13] === 0, "h264-open: one IDR picture, then recovery points with leading pictures");
  const sound = await demuxer.index(audio.id);
  check(sound.startTicks === 1024 && sound.presentedTicks === 66150 && sound.reorderDepth === 0, "h264-open: the sound's index");
  demuxer.close();
}
{
  const { tracks: [video] } = await opened("hevc-hdr10.mp4");
  check(video.codecString === "hvc1.2.4.L30.90" && video.profile === "Main 10" && video.bitDepth === 10, "hevc: profile");
  check(video.colour.primaries === 9 && video.colour.transfer === 16 && video.colour.matrix === 9 && video.colour.fullRange === false, "hevc: colour");
  check(video.hdr.kind === "pq" && video.hdr.maxCll === 1000 && video.hdr.maxFall === 400, "hevc: light levels");
  check(video.hdr.masteringDisplay.join() === "0.68,0.32,0.265,0.69,0.15,0.06,0.3127,0.329,1000,0.0001", `hevc: mastering display (${video.hdr.masteringDisplay})`);
}
{
  const av1 = (await opened("av1.mp4")).tracks[0];
  check(av1.codecString === "av01.0.00M.08" && av1.profile === "Main" && av1.level === 2 && av1.closedGops, "av1: described");
  const vp9 = (await opened("vp9.mp4")).tracks[0];
  check(vp9.codecString === "vp09.00.10.08.01.02.02.02.00" && vp9.profile === "Profile 0", "vp9: described");
  const phone = await opened("phone.mov");
  check(phone.container === "mov" && phone.creationTime === "2026-06-01T12:00:00.000Z" && !phone.indexAtFront, "phone: the file");
  check(phone.tracks[0].rotation === 90 && phone.tracks[1].startUs === 202000 && phone.tracks[1].edits[0].mediaTicks === -1, "phone: turned, and its sound late");
  check(phone.tags.MAKE === "Lime" && phone.tags.LOCATION === "+48.8577+002.2950/", "phone: tags");
  const vfr = (await opened("h264-vfr.mp4")).tracks[0];
  check(vfr.vfr && vfr.frameRate === null && vfr.minFrameTicks === 1024 && vfr.maxFrameTicks === 3072, "vfr: frame lengths");
  const wide = (await opened("h264-wide-pixel.mp4")).tracks[0];
  check(wide.pixelAspect.join(":") === "4:3" && wide.displayWidth === 85 && wide.codedWidth === 64, "wide pixel: sizes");
  const fragmented = await opened("h264-fragmented.mp4");
  check(fragmented.fragmented && fragmented.tracks[0].closedGops, "fragmented: described");
}

// The other families' fixtures: every MP4, MOV, M4A and 3GP file opens and
// counts the samples `probe` counts; the rest are refused by name.
for (const name of readdirSync("tests/fixtures/mp4").filter((name) => /\.(mp4|mov|m4a|3gp)$/.test(name))) {
  const bytes = new Uint8Array(readFileSync(`tests/fixtures/mp4/${name}`));
  const probed = await sublime.probe(new Blob([bytes]));
  const demuxer = await sublime.openDemuxer(counting(bytes));
  const counts = (tracks, field) => tracks.filter((track) => track.kind !== "other").map((track) => track[field]).join();
  check(counts(demuxer.tracks, "sampleCount") === counts(probed.tracks, "samples"), `${name}: the samples probe counts`);
  for (const track of demuxer.tracks) {
    const index = await demuxer.index(track.id, { flags: "all" });
    const packets = await demuxer.read(track.id, 0, 3);
    check(packets.every((packet, at) => same(packet.data, bytes.subarray(index.offset[at], index.offset[at] + index.size[at]))), `${name}: packets`);
  }
  demuxer.close();
}
{
  const matroska = await rejection(() => sublime.openDemuxer(new Blob([Uint8Array.of(0x1A, 0x45, 0xDF, 0xA3, 1, 2, 3, 4)])));
  check(matroska?.name === "DemuxError" && matroska.code === "container-unsupported" && matroska.container === "matroska", `matroska is refused by name (${matroska?.code})`);
  const text = await rejection(() => sublime.openDemuxer(new Blob(["not a video at all, only some words"])));
  check(text?.name === "DemuxError" && text.code === "not-video", `words are not a video (${text?.code})`);
  const empty = await rejection(() => sublime.openDemuxer(new Blob([])));
  check(empty?.name === "DemuxError" && empty.code === "not-video", `an empty file is not a video (${empty?.code})`);
  check(await rejection(() => sublime.openDemuxer("a string")) instanceof TypeError, "a source is a Blob or has read");
  // A file cut short: its index stops at the last whole sample.
  const bytes = new Uint8Array(readFileSync(`${directory}/h264-open.mp4`));
  const cut = bytes.subarray(0, bytes.length - 3000);
  const demuxer = await sublime.openDemuxer(new Blob([cut]));
  check(demuxer.warnings.some((warning) => warning.code === "truncated" && warning.message.length > 0), "cut short: a warning");
  for (const track of demuxer.tracks) {
    const index = await demuxer.index(track.id);
    check(index.count > 0 && index.count < 66 && index.offset[index.count - 1] + index.size[index.count - 1] <= cut.length, "cut short: whole samples");
    check((await demuxer.read(track.id, 0, index.count)).length === index.count, "cut short: its packets");
  }
  // No index at all (the index was at the end and is gone).
  const phone = new Uint8Array(readFileSync(`${directory}/phone.mov`));
  const headless = await rejection(() => sublime.openDemuxer(new Blob([phone.subarray(0, 9000)])));
  check(headless?.name === "DemuxError" && headless.code === "damaged", `no index: damaged (${headless?.code})`);
}
// Files that must fail cleanly: refused or opened, never a crash, and what
// opens gives an index and packets or says why not.
for (const name of readdirSync("tests/fixtures/hostile").filter((name) => /\.(mp4|mov|m4a|3gp)$/.test(name))) {
  const bytes = new Uint8Array(readFileSync(`tests/fixtures/hostile/${name}`));
  const outcome = await rejection(async () => {
    const demuxer = await sublime.openDemuxer(counting(bytes));
    for (const track of demuxer.tracks) {
      const index = await demuxer.index(track.id, { flags: "all" });
      await demuxer.read(track.id, 0, Math.min(index.count, 64));
    }
    demuxer.close();
  });
  check(outcome === null || outcome.name === "DemuxError" || outcome instanceof RangeError, `hostile ${name}: ${outcome?.name}: ${outcome?.message}`);
}

// A large file, timed.
const large = process.env.SUBLIME_DEMUX_LARGE;
if (large) {
  const megabytes = (bytes) => `${(bytes / (1 << 20)).toFixed(1)} MB`;
  // A module of its own: the one above has grown as far as the worst
  // of the files that must fail cleanly took it.
  const measured = threaded ? sublime : await Sublime.load(module);
  const moduleBytes = () => (threaded ? 0 : measured.exports.memory.buffer.byteLength);
  const size = statSync(large).size;
  for (const how of ["blob", "read"]) {
    const file = openSync(large, "r");
    const counted = { size, reads: 0, readBytes: 0 };
    counted.read = (offset, length) => {
      const buffer = Buffer.alloc(length);
      readSync(file, buffer, 0, length, offset);
      counted.reads += 1;
      counted.readBytes += length;
      return new Uint8Array(buffer.buffer, buffer.byteOffset, length);
    };
    const source = how === "blob" ? await openAsBlob(large) : counted;
    globalThis.gc?.();
    const before = process.memoryUsage().rss;
    const moduleBefore = moduleBytes();
    let started = performance.now();
    const demuxer = await measured.openDemuxer(source);
    const openMs = performance.now() - started;
    console.log(`${large} (${megabytes(size)}, ${how}): opened in ${openMs.toFixed(1)} ms; ${counted.reads} reads, ${megabytes(counted.readBytes)}; module memory ${megabytes(moduleBefore)} -> ${megabytes(moduleBytes())}`);
    for (const track of demuxer.tracks) {
      for (const flags of ["container", "keys", "all"]) {
        const reads = counted.reads;
        const readBytes = counted.readBytes;
        started = performance.now();
        const index = await demuxer.index(track.id, { flags });
        const bytesHeld = index.count * 29 + index.keyframes.byteLength;
        console.log(`  track ${track.id} (${track.codec}, ${index.count} samples, ${index.keyframes.length} sync): index with flags from ${flags} in ${(performance.now() - started).toFixed(1)} ms; ${counted.reads - reads} reads, ${megabytes(counted.readBytes - readBytes)}; arrays ${megabytes(bytesHeld)}`);
      }
      const index = await demuxer.index(track.id);
      started = performance.now();
      let packets = 0;
      let packetBytes = 0;
      const span = Math.min(index.count, 20000);
      for (let first = 0; first < span; first += 60) {
        for (const packet of await demuxer.read(track.id, first, Math.min(60, span - first))) {
          packets += 1;
          packetBytes += packet.data.length;
        }
      }
      const seconds = (performance.now() - started) / 1000;
      console.log(`  track ${track.id}: ${packets} packets (${megabytes(packetBytes)}) read 60 at a time in ${(seconds * 1000).toFixed(0)} ms: ${Math.round(packets / seconds)} packets a second, ${megabytes(packetBytes / seconds)} a second`);
    }
    globalThis.gc?.();
    console.log(`  module memory ${megabytes(moduleBytes())}; process ${megabytes(process.memoryUsage().rss - before)} over where it started`);
    demuxer.close();
    closeSync(file);
  }
}

if (threaded) {
  await sublime.close?.();
}
if (failures.length > 0) {
  console.error(`demux: ${failures.length} failed`);
  for (const failure of failures) {
    console.error(`  ${failure}`);
  }
  process.exit(1);
}
console.log(`demux: ${names.length} fixtures, their indexes, flags, packets and descriptions${threaded ? " (threads)" : ""}`);
process.exit(0);
