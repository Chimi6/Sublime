// Media through the module under node: the container conversions, the
// planned copy of a file that stays outside the module (`remux`), `probe`,
// and the push muxer fed chunks shaped as WebCodecs emits them. Run from
// the repository root after scripts/check-wasm.sh has built the modules:
//   node wasm/media.mjs <sublime.wasm>            (the plain loader)
//   node wasm/media.mjs <sublime-threads.wasm> threads
// With SUBLIME_MEDIA_DUMP=<dir> every file the muxer and the copies write
// is left there, for ffmpeg to judge (scripts/media-check does not see
// what the module writes).
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { Sublime } from "./sublime.js";
import { remux as remuxWith } from "./sublime-media.js";
import { SublimeThreads } from "./sublime-threads.js";

const [modulePath, mode] = process.argv.slice(2);
const threaded = mode === "threads";
const module = new Uint8Array(readFileSync(modulePath));
const sublime = threaded ? await SublimeThreads.load(module, { threads: 2 }) : await Sublime.load(module);
const failures = [];
const check = (condition, what) => { if (!condition) failures.push(what); };
const fixture = (name) => new Uint8Array(readFileSync(`tests/fixtures/mp4/${name}`));
const same = (left, right) => left.length === right.length && left.every((byte, index) => byte === right[index]);
const dumpDirectory = process.env.SUBLIME_MEDIA_DUMP;
const dump = (name, bytes) => {
  if (dumpDirectory) {
    mkdirSync(dumpDirectory, { recursive: true });
    writeFileSync(`${dumpDirectory}/${threaded ? "threads-" : ""}${name}`, bytes);
  }
};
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
const rejects = async (run) => {
  try {
    await run();
    return false;
  } catch {
    return true;
  }
};

// --- formats() lists the containers and their options ---
const formats = await sublime.formats();
const mp4 = formats.find((format) => format.id === "mp4");
check(mp4 && mp4.category === "video" && mp4.extensions.includes("mp4"), "formats lists mp4 as video");
const names = (options) => options.map((option) => option.name).join(",");
check(mp4 && names(mp4.read_options) === "no-audio,no-video,no-subtitles,audio-track,start,end,drop-unsupported", `mp4 read options: ${mp4 && names(mp4.read_options)}`);
check(mp4 && names(mp4.write_options) === "strip-metadata,rotate,layout", `mp4 write options: ${mp4 && names(mp4.write_options)}`);
const layout = mp4 && mp4.write_options.find((option) => option.name === "layout");
check(layout && layout.type === "choice" && layout.values.join(",") === "faststart,end,fragmented" && layout.default === "faststart", `the layout option: ${JSON.stringify(layout)}`);
check(mp4 && mp4.read_options.find((option) => option.name === "no-audio").type === "boolean", "no-audio is a boolean");
check(formats.some((format) => format.id === "m4a" && format.category === "audio"), "formats lists m4a as audio");
check((await sublime.paths()).some((path) => path.from === "mov" && path.to === "mp4"), "paths lists mov -> mp4");

// --- convert, whole in memory ---
const clip = fixture("h264-aac.mp4");
const moved = await sublime.convert(clip, "mp4", "mov");
check(moved.status === "converted" && new TextDecoder().decode(moved.bytes.slice(4, 12)) === "ftypqt  ", `mp4 -> mov: ${moved.status} ${moved.message}`);
const audio = await sublime.convert(clip, "mp4", "m4a");
check(audio.status === "converted-with-loss" && audio.losses.length === 1 && audio.losses[0].includes("video"), `mp4 -> m4a says the picture was left out: ${JSON.stringify(audio.losses)}`);
const own = await sublime.convert(clip, "mp4", "mp4", { rotate: 90, "strip-metadata": true });
check(own.status.startsWith("converted"), `mp4 -> mp4 with options: ${own.status} ${own.message}`);
const unused = await sublime.convert(clip, "mp4", "m4a", { rotate: 90 });
check(unused.warnings.some((warning) => warning.includes("rotate has no effect")), `rotate into m4a is warned of: ${JSON.stringify(unused.warnings)}`);
check((await sublime.convert(clip, "mp4", "mp4", { rotate: 45 })).status === "failed", "a turn of 45 degrees is refused");
check((await sublime.convert(clip.slice(0, 900), "mp4", "mov")).status === "failed", "a file cut short fails cleanly");

// --- probe ---
const described = await sublime.probe(counting(clip));
check(described.tracks.length === 2 && described.brand === "isom" && Math.abs(described.duration - 1) < 0.01, `probe: ${JSON.stringify(described)}`);
const [picture, sound] = described.tracks;
check(picture.kind === "video" && picture.codec === "h264" && picture.width === 64 && picture.height === 64 && picture.rotation === 0 && picture.samples === 12 && picture.keyframes === 2, `the video track: ${JSON.stringify(picture)}`);
check(sound.kind === "audio" && sound.codec === "aac" && sound.sampleRate === 22050 && sound.channels === 1 && sound.samples === 23, `the audio track: ${JSON.stringify(sound)}`);
const tagged = await sublime.probe(new Blob([fixture("gps.mov")]));
check(tagged.tags.LOCATION === "+48.8577+002.2950/" && tagged.tags.MAKE === "A Maker" && tagged.tags.TITLE === "Shot somewhere", `probe reads tags: ${JSON.stringify(tagged.tags)}`);
check((await sublime.probe(new Blob([fixture("aac-tags-cover.m4a")]))).pictures === 1, "probe counts cover art");
check((await sublime.probe(new Blob([fixture("rotated-270.mp4")]))).tracks[0].rotation === 270, "probe reads the rotation");
check(await rejects(() => sublime.probe(new Blob([new Uint8Array(64)]))), "probe rejects what is not media");
check(await rejects(() => sublime.probe(new Blob([clip.slice(0, 900)]))), "probe rejects a file with no index");
// Matroska, WebM, Ogg and MPEG-TS are read from the front: the tracks and
// tags their headers state, without the per-track counts an index gives.
const container = (name) => new Uint8Array(readFileSync(`tests/fixtures/containers/${name}`));
const matroska = counting(container("h264-aac-srt.mkv"));
const inMatroska = await sublime.probe(matroska);
check(inMatroska.brand === "matroska" && inMatroska.tracks.map((track) => track.codec).join(",") === "h264,aac,text" && inMatroska.tracks[0].width === 160 && inMatroska.tracks[0].enabled && inMatroska.tracks[1].channels === 1 && Math.abs(inMatroska.duration - 2) < 0.1, `probe of a Matroska file: ${JSON.stringify(inMatroska)}`);
check(inMatroska.tracks[0].samples === undefined, "a file without an index has no sample counts");
const inWebm = await sublime.probe(new Blob([container("vp8-opus.webm")]));
check(inWebm.tracks.map((track) => track.codec).join(",") === "vp8,opus" && inWebm.tags.TITLE === "A title", `probe of a WebM file: ${JSON.stringify(inWebm)}`);
const inOpus = await sublime.probe(new Blob([container("tone.opus")]));
check(inOpus.brand === "ogg" && inOpus.tracks.length === 1 && inOpus.tracks[0].codec === "opus" && inOpus.tracks[0].sampleRate === 48000, `probe of an Opus file: ${JSON.stringify(inOpus)}`);
const inTransport = await sublime.probe(new Blob([new Uint8Array(readFileSync("tests/fixtures/ts/h264-aac.ts"))]));
check(inTransport.brand === "mpegts" && inTransport.tracks.map((track) => track.codec).join(",") === "h264,aac" && inTransport.duration === null, `probe of a transport stream: ${JSON.stringify(inTransport)}`);
check(await rejects(() => sublime.probe(new Blob([container("h264-aac-srt.mkv").slice(0, 40)]))), "probe rejects a Matroska file cut in its header");
// A file without an index is copied by reading it through, and comes
// out as convert writes it (wasm/remux.mjs holds every pair to that).
// (Its subtitle track is not something MP4 takes from Matroska: dropped
// here, on request. Without the request the copy is refused: below.)
const whole = await sublime.convert(container("h264-aac-srt.mkv"), "mkv", "mp4", { dropUnsupported: true });
check(whole.status === "converted-with-loss" && new TextDecoder().decode(whole.bytes.slice(4, 8)) === "ftyp", `mkv -> mp4, whole: ${whole.status} ${whole.message}`);
const through = await sublime.remux(new Blob([container("h264-aac-srt.mkv")]), "mkv", "mp4", { dropUnsupported: true });
check(through.status === whole.status && through.message === whole.message && through.blob !== null && through.pieces.length === 0, `a Matroska file is copied by reading it through: ${through.status} ${through.message}`);
check(through.blob && same(new Uint8Array(await through.blob.arrayBuffer()), whole.bytes), "mkv -> mp4 read through is convert's bytes");
// A run of the source handed over in many rounds (a pass reads four
// megabytes a round) is one slice of it in the blob: Firefox copies a
// Blob of thousands of a file's slices whole when it is given a URL.
// A module stand-in hands over the rounds a long laced source makes.
{
  const sourceBytes = Uint8Array.from({ length: 300_000 }, (_, index) => (index * 7) % 251);
  const rounds = [];
  // 200 rounds of 1000 bytes each, end to end; then 50 rounds with a
  // header made here before each range, which no slice can stand for.
  for (let index = 0; index < 200; index += 1) {
    rounds.push({ rows: [`copy ${index * 1000} 1000`], bytes: [] });
  }
  for (let index = 0; index < 50; index += 1) {
    rounds.push({ rows: ["bytes 2", `copy ${200_000 + index * 1000} 1000`], bytes: [0xa3, index] });
  }
  const expected = [];
  for (const round of rounds) {
    let at = 0;
    for (const row of round.rows) {
      const [kind, first, second] = row.split(" ");
      if (kind === "bytes") {
        expected.push(...round.bytes.slice(at, at + Number(first)));
        at += Number(first);
      } else {
        expected.push(...sourceBytes.subarray(Number(first), Number(first) + Number(second)));
      }
    }
  }
  let round = 0;
  const standIn = {
    asynchronous: false,
    planBegin: () => {},
    planEnd: () => {},
    planFeed: () => ({ code: 0, message: "" }),
    planRun: () => ({ code: 3, message: "", aux: "", bytes: new Uint8Array(0), warnings: "", report: "" }),
    planStream: () => {
      if (round === rounds.length) {
        return { code: 0, message: "", aux: `size ${expected.length}\nread ${sourceBytes.length} ${sourceBytes.length}\nranges 51 250000`, bytes: new Uint8Array(0), warnings: "", report: "" };
      }
      const { rows, bytes } = rounds[round];
      round += 1;
      return { code: 5, message: "", aux: [...rows, "need 0 0"].join("\n"), bytes: Uint8Array.from(bytes), warnings: "", report: "" };
    },
  };
  const source = new Blob([sourceBytes]);
  let slicesMade = 0;
  source.slice = (...range) => {
    slicesMade += 1;
    return Blob.prototype.slice.apply(source, range);
  };
  const joined = await remuxWith(standIn, source, "mkv", "mp4", {});
  check(joined.status === "converted" && same(new Uint8Array(await joined.blob.arrayBuffer()), Uint8Array.from(expected)), `a copy handed over in 250 rounds is its bytes: ${joined.status}`);
  check(joined.ranges === 51 && slicesMade === 51, `250 ranges, 200 of them one run, are 51 slices of the source: ${joined.ranges} reported, ${slicesMade} made`);
}
// Out of MP4 there is an index, and the copy into Matroska is not one
// planned from it: it is read through, by the index and then the
// samples (`remux.mjs`), and comes out as convert writes it.
const unplanned = await sublime.remux(new Blob([clip]), "mp4", "mkv");
const unplannedWanted = await sublime.convert(clip, "mp4", "mkv");
check(unplanned.status === unplannedWanted.status && unplanned.pieces.length === 0 && unplanned.blob && same(new Uint8Array(await unplanned.blob.arrayBuffer()), unplannedWanted.bytes), `mp4 -> mkv is read through: ${unplanned.status} ${unplanned.message}`);
const fromWhole = await sublime.probe(new Blob([whole.bytes]));
check(fromWhole.tracks.length === 2 && fromWhole.tracks[0].samples === 50 && fromWhole.tracks[1].samples === 95, `the MP4 made from it holds its packets: ${JSON.stringify(fromWhole.tracks)}`);
const backAgain = await sublime.convert(whole.bytes, "mp4", "webm");
check(backAgain.status === "failed" || backAgain.status === "no-path" || backAgain.status.startsWith("converted"), "mp4 -> webm ends cleanly");
const toMatroska = await sublime.convert(clip, "mp4", "mkv");
check(toMatroska.status.startsWith("converted") && toMatroska.bytes[0] === 0x1a && toMatroska.bytes[1] === 0x45, `mp4 -> mkv: ${toMatroska.status} ${toMatroska.message}`);

// --- remux: planned in the module, copied outside it ---
const cases = [
  ["h264-aac.mp4", "mp4", "mov", {}],
  ["h264-aac.mp4", "mp4", "m4a", {}],
  ["h264-aac.mp4", "mp4", "mp4", { "no-audio": true }],
  ["h264-aac.mp4", "mp4", "mp4", { rotate: 90, layout: "end" }],
  ["h264-aac.mp4", "mp4", "mp4", { start: 0.6, end: "0:00.9" }],
  ["gps.mov", "mov", "mp4", { "strip-metadata": true }],
  ["h264-aac-fragmented.mp4", "mp4", "mp4", {}],
  ["h264-pcm.mov", "mov", "mov", {}],
  ["two-audio.mp4", "mp4", "m4a", { "audio-track": 2 }],
  ["phone.3gp", "3gp", "mp4", {}],
];
for (const [name, from, to, options] of cases) {
  const what = `${name} -> ${to} ${JSON.stringify(options)}`;
  const bytes = fixture(name);
  const whole = await sublime.convert(bytes, from, to, options);
  const planned = await sublime.remux(new Blob([bytes]), from, to, options);
  check(planned.status === whole.status && planned.message === whole.message, `${what}: the plan's status (${planned.status}: ${planned.message}) is the conversion's (${whole.status}: ${whole.message})`);
  check(JSON.stringify(planned.losses) === JSON.stringify(whole.losses) && JSON.stringify(planned.warnings) === JSON.stringify(whole.warnings), `${what}: losses and warnings agree`);
  if (!planned.blob) {
    failures.push(`${what}: no blob (${planned.status}: ${planned.message})`);
    continue;
  }
  const blobBytes = new Uint8Array(await planned.blob.arrayBuffer());
  check(same(blobBytes, whole.bytes), `${what}: the blob is the converted file (${blobBytes.length} and ${whole.bytes.length} bytes)`);
  check(planned.size === whole.bytes.length, `${what}: the size is stated`);
  dump(`remux-${name}-${Object.keys(options).join("-") || "plain"}.${to}`, blobBytes);
  // The same through a reader and a positioned sink.
  const source = counting(bytes);
  const read = await sublime.remux(source, from, to, options);
  const written = new Uint8Array(read.size);
  const end = await read.writeTo((piece, position) => written.set(piece, position), 1000);
  check(end === read.size && same(written, whole.bytes), `${what}: writeTo writes the converted file`);
  check(read.blob === null, `${what}: no blob without a Blob`);
}
// Only the index is read: the PCM file is 44 KB of samples.
const pcm = counting(fixture("h264-pcm.mov"));
const pcmPlan = await sublime.remux(pcm, "mov", "mov");
check(pcmPlan.status === "converted" && pcm.readBytes < 16000, `planning read ${pcm.readBytes} bytes of ${pcm.size} in ${pcm.reads} reads`);
check(pcmPlan.pieces.filter((piece) => !(piece instanceof Uint8Array)).length <= 30, `the copy is a few ranges: ${pcmPlan.pieces.length} pieces`);
const refused = await sublime.remux(new Blob([clip]), "mp4", "mp4", { layout: "fragmented" });
check(refused.status === "failed" && refused.blob === null, `a fragmented file is not planned: ${refused.status} ${refused.message}`);
check((await sublime.remux(new Blob([clip]), "mp4", "png")).status === "no-path", "a copy into a picture has no path");
check((await sublime.remux(new Blob([clip.slice(0, 900)]), "mp4", "mov")).status === "failed", "a file cut short fails cleanly, planned");
// Two at once take turns.
const [first, second] = await Promise.all([
  sublime.remux(new Blob([clip]), "mp4", "mov"),
  sublime.remux(new Blob([fixture("alac.m4a")]), "m4a", "mp4"),
]);
check(first.status === "converted" && second.status === "converted" && first.size !== second.size, "two copies at once each get their own file");

// --- the push muxer ---
/** A fixture's packets as ffprobe lists them, with their bytes. */
const packets = (name) => {
  const bytes = fixture(`${name}.mp4`);
  const rows = new TextDecoder().decode(fixture(`${name}.packets.txt`)).trim().split("\n");
  const timescales = rows[0].split(" ").slice(1).map(Number);
  return rows.slice(1).map((row) => {
    const [stream, pts, dts, duration, size, offset, key] = row.split(" ").map(Number);
    const micros = (ticks) => Math.round(ticks * 1e6 / timescales[stream]);
    return {
      stream, key, timestamp: micros(pts), decode: micros(dts), duration: micros(duration),
      data: bytes.subarray(offset, offset + size),
    };
  });
};
/** A packet as the encoder's output callback would receive it. */
const encoded = (packet) => ({
  type: packet.key ? "key" : "delta",
  timestamp: packet.timestamp,
  duration: packet.duration,
  byteLength: packet.data.length,
  copyTo(destination) {
    new Uint8Array(destination.buffer ?? destination, destination.byteOffset ?? 0).set(packet.data);
  },
});
/** The payload of the first box of a type in a file. */
const boxPayload = (bytes, type) => {
  const needle = new TextEncoder().encode(type);
  for (let at = 4; at + 4 <= bytes.length; at += 1) {
    if (needle.every((byte, index) => bytes[at + index] === byte)) {
      const size = new DataView(bytes.buffer, bytes.byteOffset).getUint32(at - 4);
      return bytes.slice(at + 4, at - 4 + size);
    }
  }
  throw new Error(`no ${type} box`);
};
/** Whether `chunks` lie in `file` in order. */
const holds = (file, chunks) => {
  let from = 0;
  for (const chunk of chunks) {
    const found = Buffer.from(file.buffer, file.byteOffset, file.length).indexOf(Buffer.from(chunk), from);
    if (found < 0) {
      return false;
    }
    from = found + chunk.length;
  }
  return true;
};

const h264 = packets("h264-aac");
const soundSeconds = h264.filter((packet) => packet.stream === 1).reduce((sum, packet) => sum + packet.duration, 0) / 1e6;
const videoConfig = { codec: "avc1.64000a", codedWidth: 64, codedHeight: 64, description: boxPayload(clip, "avcC") };
// No description: the module makes AAC-LC's from the rate and channels.
const audioConfig = { codec: "mp4a.40.2", sampleRate: 22050, numberOfChannels: 1 };
const muxedLengths = {};
for (const how of ["end", "faststart", "fragmented"]) {
  for (const sink of ["memory", "onData"]) {
    const what = `muxer (${how}, ${sink})`;
    const written = [];
    let length = 0;
    let backwards = 0;
    const options = { layout: how, tags: { title: "Pushed" }, fragmentDuration: 0.4 };
    if (sink === "onData") {
      options.onData = (bytes, position) => {
        if (position < length) {
          backwards += 1;
        }
        written.push([bytes.slice(), position]);
        length = Math.max(length, position + bytes.length);
      };
    }
    const mux = sublime.createMuxer("mp4", options);
    const video = mux.addTrack(videoConfig);
    const sound = mux.addTrack(audioConfig, { language: "fra" });
    for (const packet of h264) {
      // B-frames: the decode time goes with the chunk.
      const result = mux.addChunk(packet.stream === 0 ? video : sound, encoded(packet), packet.stream === 0 ? { dts: packet.decode } : {});
      if (packet.stream === 1) {
        await result;
      }
    }
    const finished = await mux.finish();
    let file = finished.bytes;
    if (sink === "onData") {
      check(finished.bytes === null, `${what}: the bytes went to onData`);
      file = new Uint8Array(length);
      for (const [bytes, position] of written) {
        file.set(bytes, position);
      }
      check(how === "fragmented" ? backwards === 0 : backwards >= 1, `${what}: ${backwards} writes went back`);
    }
    check(finished.size === file.length && finished.warnings.length === 0, `${what}: ${finished.size} bytes, ${JSON.stringify(finished.warnings)}`);
    dump(`mux-h264-aac-${how}-${sink}.mp4`, file);
    const info = await sublime.probe(new Blob([file]));
    const [v, a] = info.tracks;
    check(info.tracks.length === 2 && v.codec === "h264" && v.samples === 12 && v.keyframes === 2 && a.codec === "aac" && a.samples === 23 && a.language === "fra", `${what}: ${JSON.stringify(info.tracks)}`);
    check(Math.abs(v.duration - 1) < 0.001 && Math.abs(a.duration - soundSeconds) < 0.001, `${what}: durations ${v.duration} and ${a.duration}`);
    check(info.fragmented === (how === "fragmented") && info.tags.TITLE === "Pushed", `${what}: fragmented ${info.fragmented}, tags ${JSON.stringify(info.tags)}`);
    check(holds(file, h264.filter((packet) => packet.stream === 0).map((packet) => packet.data)), `${what}: the video chunks are in the file in order`);
    const again = await sublime.convert(file, "mp4", "mov");
    check(again.status === "converted", `${what}: the file converts on: ${again.status} ${again.message}`);
    const indexFirst = Buffer.from(file).indexOf("moov") < Buffer.from(file).indexOf("mdat");
    check(indexFirst === (how !== "end"), `${what}: the index is ${indexFirst ? "first" : "last"}`);
    muxedLengths[`${how} ${sink}`] = file.length;
    // Gathered here, a fast-start file has its index in exactly the
    // bytes it takes; written out as it grows, in the room left for it.
    const room = Buffer.from(file).indexOf("free") >= 0 && Buffer.from(file).indexOf("free") < Buffer.from(file).indexOf("mdat");
    check(room === (how === "faststart" && sink === "onData"), `${what}: ${room ? "room is left" : "no room is left"} before the media`);
  }
}
check(muxedLengths["faststart memory"] === muxedLengths["end memory"], `a fast-start file gathered by the muxer is as long as one with its index last: ${JSON.stringify(muxedLengths)}`);
check(muxedLengths["faststart onData"] > (4 << 20), `a fast-start file written out as it grows keeps the room reserved: ${muxedLengths["faststart onData"]} bytes`);

// An encoder's callbacks passed straight through: AV1 and Opus, neither
// with a description, the audio's first chunk arriving first.
const av1 = packets("av1-opus");
for (const how of ["end", "fragmented"]) {
  const what = `muxer (callbacks, ${how})`;
  const mux = sublime.createMuxer("mp4", { video: true, audio: true, layout: how, expectedDuration: 1 });
  let seenVideo = false;
  let seenAudio = false;
  for (const packet of av1) {
    if (packet.stream === 0) {
      mux.addVideoChunk(encoded(packet), seenVideo ? {} : { decoderConfig: { codec: "av01.0.00M.08", codedWidth: 64, codedHeight: 64 } });
      seenVideo = true;
    } else {
      mux.addAudioChunk(encoded(packet), seenAudio ? {} : { decoderConfig: { codec: "opus", sampleRate: 48000, numberOfChannels: 1 } });
      seenAudio = true;
    }
  }
  const finished = await mux.finish();
  dump(`mux-av1-opus-${how}.mp4`, finished.bytes);
  const info = await sublime.probe(new Blob([finished.bytes]));
  check(info.tracks.length === 2 && info.tracks[0].codec === "av1" && info.tracks[0].samples === 12 && info.tracks[1].codec === "opus" && info.tracks[1].samples === 51, `${what}: ${JSON.stringify(info.tracks)}`);
  // The record made from the key frame says what ffmpeg's says (profile,
  // level, bit depth, subsampling), and carries the key frame's own
  // sequence header after it.
  const record = boxPayload(finished.bytes, "av1C");
  const sequenceHeader = av1.find((packet) => packet.stream === 0).data.subarray(0, 12);
  check(same(record.subarray(0, 4), boxPayload(fixture("av1-opus.mp4"), "av1C").subarray(0, 4)) && same(record.subarray(4), sequenceHeader), `${what}: the AV1 record is read from the first key frame: ${Buffer.from(record).toString("hex")}`);
}

// An audio file, and QuickTime.
for (const format of ["m4a", "mov"]) {
  const mux = sublime.createMuxer(format, { audio: audioConfig, layout: "faststart", reserve: 4096 });
  for (const packet of h264.filter((packet) => packet.stream === 1)) {
    mux.addAudioChunk(encoded(packet));
  }
  const finished = await mux.finish();
  dump(`mux-aac.${format}`, finished.bytes);
  const info = await sublime.probe(new Blob([finished.bytes]));
  check(info.tracks.length === 1 && info.tracks[0].samples === 23 && info.brand === (format === "m4a" ? "M4A" : "qt"), `muxer (${format}): ${JSON.stringify(info)}`);
}

// A reserve too small, in a file written out as it grows: the index goes
// last, and finish says so.
{
  const file = new Uint8Array(1 << 16);
  let length = 0;
  const onData = (bytes, position) => {
    file.set(bytes, position);
    length = Math.max(length, position + bytes.length);
  };
  const mux = sublime.createMuxer("mp4", { tracks: [videoConfig], layout: "faststart", reserve: 16, onData });
  for (const packet of h264.filter((packet) => packet.stream === 0)) {
    mux.addChunk(0, packet.data, { timestamp: packet.timestamp, dts: packet.decode, key: packet.key === 1 });
  }
  const finished = await mux.finish();
  check(finished.warnings.length === 1 && finished.warnings[0].includes("reserved"), `a small reserve is warned of: ${JSON.stringify(finished.warnings)}`);
  check((await sublime.probe(new Blob([file.subarray(0, length)]))).tracks[0].samples === 12, "and the file is whole");
}

// Fast start with no `onData`: the muxer holds the file, so the index
// goes in before the media in exactly its own length. (1.3.0 left the
// whole reserve in the file: 4 MiB around 56 KB of Opus.)
{
  const opus = av1.filter((packet) => packet.stream === 1);
  const media = opus.reduce((sum, packet) => sum + packet.data.length, 0);
  const build = async (format, options, withVideo) => {
    const mux = sublime.createMuxer(format, { audio: true, video: withVideo, ...options });
    let seenVideo = false;
    let seenAudio = false;
    for (const packet of withVideo ? av1 : opus) {
      if (packet.stream === 0) {
        mux.addVideoChunk(encoded(packet), seenVideo ? {} : { decoderConfig: { codec: "av01.0.00M.08", codedWidth: 64, codedHeight: 64 } });
        seenVideo = true;
      } else {
        mux.addAudioChunk(encoded(packet), seenAudio ? {} : { decoderConfig: { codec: "opus", sampleRate: 48000, numberOfChannels: 1 } });
        seenAudio = true;
      }
    }
    return mux.finish();
  };
  for (const [format, withVideo, options] of [
    ["m4a", false, { layout: "faststart" }],
    ["m4a", false, { faststart: true }],
    ["m4a", false, { layout: "faststart", reserve: 16 }],
    ["m4a", false, { layout: "faststart", expectedDuration: 3600 }],
    ["mp4", true, { layout: "faststart" }],
    ["mov", true, { layout: "faststart" }],
  ]) {
    const what = `a fast-start ${format} gathered by the muxer ${JSON.stringify(options)}`;
    const finished = await build(format, options, withVideo);
    const last = await build(format, { layout: "end" }, withVideo);
    const file = finished.bytes;
    dump(`mux-compact-${withVideo ? "av1-" : ""}opus-${Object.keys(options).join("-")}.${format}`, file);
    const chunks = withVideo ? av1.reduce((sum, packet) => sum + packet.data.length, 0) : media;
    check(file.length === last.bytes.length && finished.size === file.length && file.length < chunks + 4096, `${what}: ${file.length} bytes for ${chunks} of media (${last.bytes.length} with the index last)`);
    check(finished.warnings.length === 0, `${what}: ${JSON.stringify(finished.warnings)}`);
    const text = Buffer.from(file);
    check(text.indexOf("moov") > 0 && text.indexOf("moov") < text.indexOf("mdat") && text.indexOf("free") < 0, `${what}: the index is first and no room is left`);
    const info = await sublime.probe(new Blob([file]));
    const sound = info.tracks[info.tracks.length - 1];
    check(info.tracks.length === (withVideo ? 2 : 1) && sound.codec === "opus" && sound.samples === 51 && (!withVideo || info.tracks[0].samples === 12), `${what}: ${JSON.stringify(info.tracks)}`);
    // Every chunk is where the index says: the file converts on to the
    // packets it was given.
    const again = await sublime.convert(file, format, "mkv");
    const before = await sublime.convert(last.bytes, format, "mkv");
    check(again.status.startsWith("converted") && same(again.bytes, before.bytes), `${what}: holds the packets of the file with its index last: ${again.status} ${again.message}`);
    check(holds(file, opus.map((packet) => packet.data)), `${what}: the chunks are in the file in order`);
  }
}

// What is refused.
check(await rejects(async () => {
  const mux = sublime.createMuxer("mp4");
  mux.addTrack({ codec: "theora", codedWidth: 64, codedHeight: 64 });
  await mux.finish();
}), "an unknown codec is refused");
check(await rejects(async () => {
  const mux = sublime.createMuxer("mp4");
  mux.addTrack({ codec: "avc1.64000a", codedWidth: 64, codedHeight: 64 });
  await mux.finish();
}), "H.264 without a description (Annex B) is refused");
check(await rejects(async () => {
  const mux = sublime.createMuxer("m4a");
  mux.addTrack(videoConfig);
  await mux.finish();
}), "video in M4A is refused");
check(await rejects(async () => {
  const mux = sublime.createMuxer("avi");
  await mux.finish();
}), "an unknown container is refused");
check(await rejects(async () => {
  const mux = sublime.createMuxer("mp4", { tracks: [audioConfig] });
  await mux.addChunk(0, new Uint8Array(8), { timestamp: 1000, type: "key" });
  await mux.addChunk(0, new Uint8Array(8), { timestamp: 0, type: "key" });
  await mux.finish();
}), "time going backwards is refused");
check(await rejects(async () => {
  const mux = sublime.createMuxer("mp4", { tracks: [audioConfig] });
  await mux.finish();
  await mux.addChunk(0, new Uint8Array(8), { timestamp: 0, type: "key" });
}), "a chunk after finish is refused");
{
  const mux = sublime.createMuxer("mp4", { tracks: [audioConfig] });
  mux.close();
  check((await sublime.convert(clip, "mp4", "mov")).status === "converted", "a closed muxer leaves the module working");
}

// --- a stream the target cannot hold: refused, with an error a page can act on ---
{
  const matroska = container("h264-aac-srt.mkv");
  const vorbis = container("vp9-vorbis.webm");
  // Every stream WebM cannot hold, not the first alone.
  const refused = await sublime.convert(matroska, "mkv", "webm");
  check(refused.status === "failed" && refused.bytes.length === 0 && refused.crashed === false, `mkv (H.264, AAC, SubRip) -> webm is refused: ${refused.status} ${refused.message}`);
  check(JSON.stringify(refused.error) === JSON.stringify({
    code: "stream-unsupported",
    target: "webm",
    streams: [
      { index: 0, kind: "video", codec: "h264", holdableIn: ["mkv", "mp4", "mov"] },
      { index: 1, kind: "audio", codec: "aac", holdableIn: ["mkv", "mp4", "mov", "m4a"] },
      { index: 2, kind: "subtitle", codec: "text", holdableIn: ["mkv"] },
    ],
  }), `the refusal lists every stream: ${JSON.stringify(refused.error)}`);
  check(refused.message === "webm cannot hold track 1 (video, h264; mkv, mp4 and mov can) or track 2 (audio, aac; mkv, mp4, mov and m4a can) or track 3 (subtitle, text; mkv can). Streams are copied, never re-encoded: convert to a container that holds them, leave the tracks out (noVideo, noAudio, noSubtitles), or pass dropUnsupported to drop what webm cannot hold (each reported as a loss)", `the message names the options as a page passes them: ${refused.message}`);
  // A copy read through says the same, in the same words.
  const refusedThrough = await sublime.remux(new Blob([matroska]), "mkv", "webm");
  check(refusedThrough.status === "failed" && refusedThrough.message === refused.message && JSON.stringify(refusedThrough.error) === JSON.stringify(refused.error), `remux read through refuses in a page's words: ${refusedThrough.message}`);
  // The streams are the ones probe lists, by index.
  const probed = await sublime.probe(new Blob([matroska]));
  check(refused.error.streams.every((stream) => probed.tracks[stream.index].kind === stream.kind && probed.tracks[stream.index].codec === stream.codec), "a refused stream's index, kind and codec are probe's");
  // A silent MP4 is not written unasked.
  const silent = await sublime.convert(vorbis, "webm", "mp4");
  check(silent.status === "failed" && silent.error && silent.error.code === "stream-unsupported" && silent.error.target === "mp4" && JSON.stringify(silent.error.streams) === JSON.stringify([{ index: 1, kind: "audio", codec: "vorbis", holdableIn: ["mkv", "webm", "ogg"] }]), `webm (VP9, Vorbis) -> mp4 is refused for the sound: ${silent.status} ${JSON.stringify(silent.error)}`);
  // What a page offers next: drop it, or leave it out.
  for (const [options, loss] of [
    [{ dropUnsupported: true }, "track 2 (audio, vorbis) was dropped: mp4 does not hold it"],
    [{ "drop-unsupported": true }, "track 2 (audio, vorbis) was dropped: mp4 does not hold it"],
    [{ noAudio: true }, "the audio track (vorbis) was left out"],
  ]) {
    const made = await sublime.convert(vorbis, "webm", "mp4", options);
    check(made.status === "converted-with-loss" && made.error === null && made.losses.includes(loss), `webm -> mp4 ${JSON.stringify(options)}: ${made.status} ${JSON.stringify(made.losses)} ${made.message}`);
    const held = made.bytes.length ? await sublime.probe(new Blob([made.bytes])) : { tracks: [] };
    check(held.tracks.length === 1 && held.tracks[0].codec === "vp9", `webm -> mp4 ${JSON.stringify(options)} holds the video: ${JSON.stringify(held.tracks)}`);
  }
  // The subtitles left out, by either name, from convert and remux.
  for (const options of [{ noSubtitles: true }, { "no-subtitles": true }]) {
    for (const [bytes, from, to] of [[matroska, "mkv", "mp4"], [fixture("subtitle.mp4"), "mp4", "mkv"], [fixture("subtitle.mp4"), "mp4", "mp4"]]) {
      const what = `${from} -> ${to} ${JSON.stringify(options)}`;
      const made = await sublime.convert(bytes, from, to, options);
      check(made.status === "converted-with-loss" && made.losses.includes("the subtitle track (text) was left out"), `${what}: ${made.status} ${JSON.stringify(made.losses)} ${made.message}`);
      const held = await sublime.probe(new Blob([made.bytes]));
      check(held.tracks.map((track) => track.kind).join() === "video,audio", `${what} holds picture and sound: ${JSON.stringify(held.tracks)}`);
      const copied = await sublime.remux(new Blob([bytes]), from, to, options);
      check(copied.status === made.status && same(new Uint8Array(await copied.blob.arrayBuffer()), made.bytes), `remux ${what} makes convert's file: ${copied.status} ${copied.message}`);
    }
  }
  // An MP3 track into MP3 is copied: the settings of an encoder are not
  // used, and the length is the container's to the sample.
  const sung = await sublime.convert(fixture("h264-mp3.mp4"), "mp4", "mp3", { quality: 50 });
  check(sung.status === "converted-with-loss" && sung.losses.length === 1 && sung.warnings.some((warning) => warning.startsWith("the MP3 is copied as it is")), `an MP3 track is copied: ${sung.status} ${JSON.stringify(sung.losses)} ${JSON.stringify(sung.warnings)} ${sung.message}`);
  const heard = await sublime.convert(sung.bytes, "mp3", "wav");
  check(heard.bytes.length >= 44144 && heard.bytes.length < 44400, `the copy plays one second of 22.05 kHz: ${heard.bytes.length} bytes of WAV`);
  // Dropping what the target cannot hold may leave nothing: a failure
  // with its own code and the streams dropped, from convert and remux.
  for (const [bytes, from, to, options, dropped] of [
    [vorbis, "webm", "m4a", { dropUnsupported: true }, [1]],
    [vorbis, "webm", "mp4", { dropUnsupported: true, noVideo: true }, [1]],
    [matroska, "mkv", "webm", { dropUnsupported: true }, [0, 1, 2]],
    [fixture("subtitle.mp4"), "mp4", "mov", { dropUnsupported: true, noVideo: true, noAudio: true }, [2]],
  ]) {
    const what = `${from} -> ${to} ${JSON.stringify(options)}`;
    const empty = await sublime.convert(bytes, from, to, options);
    check(empty.status === "failed" && empty.error?.code === "no-streams" && empty.error.target === to && JSON.stringify(empty.error.streams.map((stream) => stream.index)) === JSON.stringify(dropped) && empty.message.startsWith(`nothing is left to write: ${to} cannot hold`) && empty.message.includes("dropped as dropUnsupported asks"), `${what} leaves nothing: ${empty.status} ${JSON.stringify(empty.error)} ${empty.message}`);
    const copied = await sublime.remux(new Blob([bytes]), from, to, options);
    check(copied.status === "failed" && copied.message === empty.message && JSON.stringify(copied.error) === JSON.stringify(empty.error) && copied.blob === null, `remux ${what} leaves nothing as convert does: ${copied.status} ${JSON.stringify(copied.error)}`);
  }
  // The index of a copy into MP4 from another family goes last, which
  // `layout: "faststart"` hears as a warning: of a file written, never of
  // a copy refused or failed.
  const LAYOUT = "the index is written after the media when the container changes; convert the result into its own format to move it to the front";
  for (const [options, wrote] of [
    [{ layout: "faststart" }, false],
    [{ layout: "faststart", start: 1 }, false],
    [{ layout: "faststart", dropUnsupported: true }, true],
  ]) {
    const what = `mkv -> mp4 ${JSON.stringify(options)}`;
    const made = await sublime.convert(matroska, "mkv", "mp4", options);
    const copied = await sublime.remux(new Blob([matroska]), "mkv", "mp4", options);
    for (const [how, result] of [["convert", made], ["remux", copied]]) {
      check(result.status.startsWith("converted") === wrote && result.warnings.includes(LAYOUT) === wrote, `${how} ${what}: ${result.status}, warnings ${JSON.stringify(result.warnings)}`);
    }
  }
  // Any other failure has no such error, and a conversion that worked has none.
  check((await sublime.convert(matroska.slice(0, 40), "mkv", "mp4")).error === null, "a damaged file fails without a refusal");
  check((await sublime.convert(clip, "mp4", "mov")).error === null && (await sublime.convert(clip, "mp4", "mkv", { dropUnsupported: true })).status === "converted", "a file the target holds all of converts, asked to drop or not");
  // A target that is sound alone leaves the picture out, as writing m4a does.
  const sound = await sublime.convert(container("vp8-opus.webm"), "webm", "ogg");
  check(sound.status === "converted-with-loss" && sound.error === null && sound.losses.join() === "the video track (vp8) was left out", `webm -> ogg leaves the picture out: ${sound.status} ${JSON.stringify(sound.losses)}`);
  const noSound = await sublime.convert(clip, "mp4", "ogg");
  check(noSound.status === "failed" && JSON.stringify(noSound.error?.streams) === JSON.stringify([{ index: 1, kind: "audio", codec: "aac", holdableIn: ["mkv", "mp4", "mov", "m4a"] }]), `mp4 (H.264, AAC) -> ogg is refused for the sound alone: ${noSound.status} ${JSON.stringify(noSound.error)}`);
  // The planned copy says the same as the conversion.
  const subtitled = fixture("subtitle.mp4");
  const whole = await sublime.convert(subtitled, "mp4", "mov");
  const planned = await sublime.remux(new Blob([subtitled]), "mp4", "mov");
  check(whole.status === "failed" && whole.error?.code === "stream-unsupported" && whole.error.target === "mov" && whole.error.streams.length === 1 && whole.error.streams[0].kind === "subtitle" && whole.error.streams[0].holdableIn.join() === "mp4", `mp4 with subtitles -> mov is refused: ${whole.status} ${JSON.stringify(whole.error)}`);
  check(planned.status === "failed" && planned.blob === null && planned.pieces.length === 0 && JSON.stringify(planned.error) === JSON.stringify(whole.error) && planned.message === whole.message, `remux refuses as convert does: ${planned.status} ${planned.message} ${JSON.stringify(planned.error)}`);
  for (const options of [{ dropUnsupported: true }, { "drop-unsupported": true }]) {
    const dropped = await sublime.remux(new Blob([subtitled]), "mp4", "mov", options);
    const converted = await sublime.convert(subtitled, "mp4", "mov", options);
    check(dropped.status === "converted-with-loss" && dropped.error === null && dropped.losses.some((loss) => loss.includes("(subtitle, text) was dropped: mov does not hold it")) && same(new Uint8Array(await dropped.blob.arrayBuffer()), converted.bytes), `remux ${JSON.stringify(options)} drops the subtitles and says so: ${dropped.status} ${JSON.stringify(dropped.losses)}`);
  }
  check((await sublime.remux(new Blob([clip]), "mp4", "mov")).error === null, "a planned copy that worked has no error");
}

// --- what a copy left out, removed or cut is said in the same words by every container ---
{
  const webm = container("vp8-opus.webm");
  for (const [bytes, format, codec] of [[clip, "mp4", "aac"], [webm, "webm", "opus"]]) {
    const muted = await sublime.convert(bytes, format, format, { noAudio: true });
    check(muted.status === "converted-with-loss" && muted.losses.includes(`the audio track (${codec}) was left out`), `${format} -> ${format}, muted: ${muted.status} ${JSON.stringify(muted.losses)}`);
    const stripped = await sublime.convert(format === "mp4" ? fixture("gps.mp4") : bytes, format, "mkv", { stripMetadata: true });
    check(stripped.status === "converted-with-loss" && stripped.losses.includes("tags and other metadata were removed"), `${format} -> mkv, stripped: ${stripped.status} ${JSON.stringify(stripped.losses)}`);
  }
  for (const [bytes, format, start, end, key] of [[clip, "mp4", 0.7, 0.9, "0.500"], [webm, "webm", 1.5, 1.9, "1.000"]]) {
    const cut = await sublime.convert(bytes, format, format, { start, end });
    check(cut.status === "converted-with-loss" && cut.losses.includes(`cut to the stretch from ${key} s to ${end.toFixed(3)} s`), `${format} cut: ${cut.status} ${JSON.stringify(cut.losses)}`);
    check(cut.warnings.some((warning) => warning.startsWith(`the cut starts at ${key} s, the key frame before ${start.toFixed(3)} s`)), `${format} cut says where it starts: ${JSON.stringify(cut.warnings)}`);
  }
}

// --- tags that describe the old file stay behind when the family changes ---
{
  // What `ffmpeg -i clip.mp4 -c copy clip.mkv` writes: the MP4's brands
  // and ffmpeg's name as tags.
  const fromMp4 = container("from-mp4.mkv");
  const before = await sublime.probe(new Blob([fromMp4]));
  check(["MAJOR_BRAND", "MINOR_VERSION", "COMPATIBLE_BRANDS", "ENCODER", "TITLE", "COMMENT"].every((name) => name in before.tags), `the Matroska file has the old MP4's brands as tags: ${JSON.stringify(before.tags)}`);
  for (const to of ["mp4", "mov"]) {
    const crossed = await sublime.convert(fromMp4, "mkv", to);
    const after = await sublime.probe(new Blob([crossed.bytes]));
    check(crossed.status.startsWith("converted") && Object.keys(after.tags).sort().join() === (to === "mp4" ? "COMMENT,TITLE" : "COMMENT,TITLE") && after.tags.TITLE === "A title" && after.tags.COMMENT === "Kept", `mkv -> ${to} carries the tags a person set and no other: ${crossed.status} ${JSON.stringify(after.tags)}`);
  }
  const within = await sublime.probe(new Blob([(await sublime.convert(fromMp4, "mkv", "mkv")).bytes]));
  check(within.tags.MAJOR_BRAND === "isom" && "ENCODER" in within.tags, `mkv -> mkv keeps the file's tags as they are: ${JSON.stringify(within.tags)}`);
}

// --- an option's name, either way it is written, at every entry point ---
// `noAudio` and `"no-audio"` are one option: the module takes both.
{
  const spellings = [
    ["mp4", [{ noAudio: true }, { "no-audio": true }]],
    ["mp4", [{ stripMetadata: true, rotate: 90 }, { "strip-metadata": true, rotate: 90 }]],
    ["m4a", [{ audioTrack: 1 }, { "audio-track": 1 }]],
  ];
  for (const [to, [camel, kebab]] of spellings) {
    const what = `${JSON.stringify(camel)} and ${JSON.stringify(kebab)}`;
    const source = fixture("two-audio.mp4");
    const [convertedCamel, convertedKebab] = [await sublime.convert(source, "mp4", to, camel), await sublime.convert(source, "mp4", to, kebab)];
    check(convertedCamel.status.startsWith("converted") && convertedCamel.status === convertedKebab.status && same(convertedCamel.bytes, convertedKebab.bytes), `convert takes ${what}: ${convertedCamel.status} ${convertedCamel.message}; ${convertedKebab.status} ${convertedKebab.message}`);
    const [plannedCamel, plannedKebab] = [await sublime.remux(new Blob([source]), "mp4", to, camel), await sublime.remux(new Blob([source]), "mp4", to, kebab)];
    check(plannedCamel.status === convertedCamel.status && plannedKebab.status === convertedCamel.status, `remux takes ${what}: ${plannedCamel.status} ${plannedCamel.message}; ${plannedKebab.status} ${plannedKebab.message}`);
    if (plannedCamel.blob && plannedKebab.blob) {
      check(same(new Uint8Array(await plannedCamel.blob.arrayBuffer()), convertedCamel.bytes) && same(new Uint8Array(await plannedKebab.blob.arrayBuffer()), convertedCamel.bytes), `remux with ${what} writes what convert writes`);
    }
    check(JSON.stringify(plannedCamel.warnings) === JSON.stringify(plannedKebab.warnings) && JSON.stringify(plannedCamel.losses) === JSON.stringify(convertedKebab.losses), `${what}: the same warnings and losses`);
  }
  const unknown = await sublime.remux(new Blob([clip]), "mp4", "mp4", { noSuchThing: true });
  check(unknown.status === "failed" && unknown.message === "unknown option 'noSuchThing'", `an unknown option is named as it was given: ${unknown.message}`);
  // The muxer's own options and a track's.
  const muxed = [];
  for (const [options, extra] of [
    [{ layout: "fragmented", fragmentDuration: 0.4, expectedDuration: 1 }, { language: "fra", timescale: 22050 }],
    [{ layout: "fragmented", "fragment-duration": 0.4, "expected-duration": 1 }, { language: "fra", timescale: 22050 }],
  ]) {
    const mux = sublime.createMuxer("mp4", options);
    const sound = mux.addTrack(audioConfig, extra);
    for (const packet of h264.filter((packet) => packet.stream === 1)) {
      mux.addChunk(sound, encoded(packet));
    }
    muxed.push((await mux.finish()).bytes);
  }
  const pieces = (bytes) => Buffer.from(bytes).toString("latin1").split("moof").length - 1;
  check(same(muxed[0], muxed[1]) && pieces(muxed[0]) >= 2, `createMuxer takes fragmentDuration and "fragment-duration": ${muxed[0].length} and ${muxed[1].length} bytes, ${pieces(muxed[0])} pieces`);
  const spelled = [];
  for (const options of [{ faststart: true, reserve: 2048 }, { "faststart": true, "reserve": 2048 }, { layout: "faststart", reserve: 2048 }]) {
    const mux = sublime.createMuxer("m4a", { ...options, onData() {} });
    spelled.push(mux);
    mux.close();
  }
  check(spelled.length === 3, "createMuxer takes its layout by either option");
  // encodeRGBA and encodeAudio.
  const dots = new Uint8ClampedArray(16 * 16 * 4).map((_, index) => (index * 7) & 255);
  const [fitCamel, fitKebab] = [await sublime.encodeRGBA(16, 16, dots, "png", { width: 8, height: 4, fit: "fill" }), await sublime.encodeRGBA(16, 16, dots, "png", { "width": 8, "height": 4, "fit": "fill" })];
  check(fitCamel.status.startsWith("converted") && same(fitCamel.bytes, fitKebab.bytes), `encodeRGBA takes its options: ${fitCamel.status} ${fitCamel.message}`);
  const beeps = Int16Array.from({ length: 4410 }, (_, index) => Math.round(8000 * Math.sin(index / 11)));
  const wrongCamel = await sublime.encodeAudio(beeps, { sampleRate: 44100, channels: 1 }, "flac", { noAudio: true });
  const wrongKebab = await sublime.encodeAudio(beeps, { sampleRate: 44100, channels: 1 }, "flac", { "no-audio": true });
  if (wrongCamel.status !== "unknown-format") {
    check(wrongCamel.status === "converted" && same(wrongCamel.bytes, wrongKebab.bytes) && wrongCamel.warnings.join() === wrongKebab.warnings.join() && wrongCamel.warnings.some((warning) => warning.startsWith("no-audio has no effect")), `encodeAudio takes either spelling and warns of what it does not use: ${wrongCamel.status} ${JSON.stringify(wrongCamel.warnings)} ${JSON.stringify(wrongKebab.warnings)}`);
  }
  const pixelsCamel = await sublime.encodeRGBA(16, 16, dots, "png", { stripMetadata: true });
  if (pixelsCamel.status !== "unknown-format") {
    check(pixelsCamel.status === "converted" && pixelsCamel.warnings.some((warning) => warning.startsWith("strip-metadata has no effect")), `encodeRGBA takes a name in camel case: ${pixelsCamel.status} ${pixelsCamel.message} ${JSON.stringify(pixelsCamel.warnings)}`);
  }
}

// --- AAC into ADTS and back: copied, as the command line copies it ---
// A container's AAC track into `.aac` is its access units behind ADTS
// headers, never decoded and encoded again; an ADTS stream into M4A and
// back is the same frames. `remux` copies only between containers and
// leaves these to `convert`.
if (formats.some((format) => format.id === "aac")) {
  const adtsUnits = (bytes) => {
    let at = 0;
    if (bytes[0] === 0x49 && bytes[1] === 0x44 && bytes[2] === 0x33) {
      at = 10 + ((bytes[6] << 21) | (bytes[7] << 14) | (bytes[8] << 7) | bytes[9]);
    }
    const units = [];
    while (at + 7 <= bytes.length && bytes[at] === 0xff) {
      const length = ((bytes[at + 3] & 3) << 11) | (bytes[at + 4] << 3) | (bytes[at + 5] >> 5);
      const header = bytes[at + 1] & 1 ? 7 : 9;
      units.push(bytes.subarray(at + header, at + length));
      at += length;
    }
    return { units, whole: at === bytes.length };
  };
  const intoAdts = await sublime.convert(clip, "mp4", "aac", { stripMetadata: true });
  const copied = adtsUnits(intoAdts.bytes);
  check(intoAdts.status === "converted-with-loss" && copied.whole && copied.units.length === 23 && intoAdts.losses.some((loss) => loss.includes("edit list")), `mp4 -> aac copies the AAC track: ${intoAdts.status} ${intoAdts.message} ${JSON.stringify(intoAdts.losses)}`);
  const intoM4a = await sublime.convert(intoAdts.bytes, "aac", "m4a");
  check(intoM4a.status.startsWith("converted") && intoM4a.warnings.some((warning) => warning.includes("no edit list")), `aac -> m4a copies the frames: ${intoM4a.status} ${intoM4a.message}`);
  const back = await sublime.convert(intoM4a.bytes, "m4a", "aac");
  check(back.status.startsWith("converted") && same(back.bytes, intoAdts.bytes), `mp4 -> aac -> m4a -> aac is the same frames: ${back.status} ${back.message}`);
  // Tags are dropped from ADTS by default (Firefox refuses a stream
  // behind an ID3 tag), a loss; `adtsTags` writes them ahead.
  const tagged = fixture("aac-tags-cover.m4a");
  const untagged = await sublime.convert(tagged, "m4a", "aac");
  check(untagged.bytes[0] === 0xff && untagged.losses.some((loss) => loss.includes("adts-tags")), `m4a -> aac drops the tags: ${untagged.bytes.subarray(0, 3)} ${JSON.stringify(untagged.losses)}`);
  const withTags = await sublime.convert(tagged, "m4a", "aac", { adtsTags: true });
  check(withTags.bytes[0] === 0x49 && withTags.bytes[1] === 0x44 && withTags.bytes[2] === 0x33 && same(adtsUnits(withTags.bytes).units.flatMap((unit) => [...unit]), adtsUnits(untagged.bytes).units.flatMap((unit) => [...unit])), `m4a -> aac with adtsTags writes an ID3 tag: ${withTags.status} ${withTags.message}`);
  const aac = formats.find((format) => format.id === "aac");
  check(aac.write_options.some((option) => option.name === "adts-tags" && option.type === "boolean"), `aac lists adts-tags: ${names(aac.write_options)}`);
  const notCopied = await sublime.remux(new Blob([clip]), "mp4", "aac");
  check(notCopied.status === "no-path" || notCopied.status === "failed", `remux leaves mp4 -> aac to convert: ${notCopied.status} ${notCopied.message}`);
}

if (threaded) {
  sublime.close();
}
if (failures.length > 0) {
  console.error(failures.join("\n"));
  process.exit(1);
}
console.log(`media (${threaded ? "threaded loader" : "plain loader"}): ok`);
