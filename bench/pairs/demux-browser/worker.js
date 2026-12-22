// What page.html runs, in a dedicated worker or (imported) on the page: a
// file opened with `openDemuxer`, its tracks configured in WebCodecs from
// what the demuxer says, and every packet decoded.
import { Sublime } from "/wasm/sublime.js";
import { SublimeThreads } from "/wasm/sublime-threads.js";

const MODULES = { small: "sublime.wasm", fast: "sublime-fast.wasm", threads: "sublime-threads.wasm" };

async function load(loader) {
  const url = new URL(`/module/${MODULES[loader]}`, location.href);
  return loader === "threads" ? SublimeThreads.load(url, { threads: 2 }) : Sublime.load(url);
}

/** Decodes samples `from` on of a video track; what came out and what went wrong. */
async function decodeVideo(demuxer, track, index, from, typeOfFirst) {
  const frames = [];
  let failure = null;
  const decoder = new VideoDecoder({
    output: (frame) => {
      frames.push(frame.timestamp);
      frame.close();
    },
    error: (error) => {
      failure = String(error.message ?? error);
    },
  });
  const config = { codec: track.codecString, codedWidth: track.codedWidth, codedHeight: track.codedHeight };
  if (track.description) {
    config.description = track.description;
  }
  decoder.configure(config);
  const ticks = (sample) => Math.round(((index.dts[sample] + index.ptsOffset[sample] - index.startTicks) * 1e6) / index.timescale);
  try {
    for (let first = from; first < index.count && !failure; first += 16) {
      for (const packet of await demuxer.read(track.id, first, 16)) {
        const sample = packet.sample;
        const key = sample === from ? typeOfFirst : (index.flags[sample] & 1 ? "key" : "delta");
        decoder.decode(new EncodedVideoChunk({
          type: key,
          timestamp: ticks(sample),
          duration: Math.round((index.duration[sample] * 1e6) / index.timescale),
          data: packet.data,
          transfer: [packet.data.buffer],
        }));
      }
    }
    await decoder.flush();
  } catch (error) {
    failure ??= String(error.message ?? error);
  }
  if (decoder.state !== "closed") {
    decoder.close();
  }
  const ordered = frames.every((time, at) => at === 0 || time > frames[at - 1]);
  // The frames shown from `from` on: those not before it in presentation order.
  let wanted = 0;
  for (let sample = from; sample < index.count; sample += 1) {
    wanted += ticks(sample) >= ticks(from) ? 1 : 0;
  }
  return { frames: frames.length, wanted, samples: index.count - from, ordered, first: frames[0] ?? null, failure };
}

async function decodeAudio(demuxer, track, index) {
  let frames = 0;
  let failure = null;
  const decoder = new AudioDecoder({
    output: (data) => {
      frames += data.numberOfFrames;
      data.close();
    },
    error: (error) => {
      failure = String(error.message ?? error);
    },
  });
  const config = { codec: track.codecString, sampleRate: track.sampleRate, numberOfChannels: track.channels };
  if (track.description) {
    config.description = track.description;
  }
  try {
    decoder.configure(config);
    for (const packet of await demuxer.read(track.id, 0, index.count)) {
      decoder.decode(new EncodedAudioChunk({
        type: "key",
        timestamp: Math.round((index.dts[packet.sample] * 1e6) / index.timescale),
        data: packet.data,
      }));
    }
    await decoder.flush();
  } catch (error) {
    failure ??= String(error.message ?? error);
  }
  if (decoder.state !== "closed") {
    decoder.close();
  }
  return { frames, packets: index.count, failure };
}

/** Times opening a file, its index at each level of flags, and reading its packets; nothing is decoded. */
async function time(sublime, blob) {
  const memory = () => (sublime.exports ? Math.round(sublime.exports.memory.buffer.byteLength / (1 << 20)) : null);
  // What reading the whole `Blob` costs here, 4 MiB at a time, with
  // nothing done to the bytes: what a pass over the file cannot beat.
  let started = performance.now();
  const sync = typeof FileReaderSync === "function" ? new FileReaderSync() : null;
  for (let at = 0; at < blob.size; at += 4 << 20) {
    const slice = blob.slice(at, at + (4 << 20));
    if (sync) {
      sync.readAsArrayBuffer(slice);
    } else {
      await slice.arrayBuffer();
    }
  }
  const blobReadMs = performance.now() - started;
  started = performance.now();
  // A file without an index of its own (Matroska, WebM, MPEG-TS) opened
  // without reading it through: its key times from the Cues and a key
  // frame read by time, before the pass that `openDemuxer` otherwise makes.
  const lazy = await sublime.openDemuxer(blob, { index: "lazy" });
  const early = { blobReadMs, lazyOpenMs: performance.now() - started, lazy: !lazy.indexComplete };
  const picture = lazy.tracks.find((track) => track.kind === "video");
  if (early.lazy && picture) {
    started = performance.now();
    const keys = await lazy.keyTimes(picture.id);
    early.cues = keys.pts.length;
    early.keyTimesMs = performance.now() - started;
    if (keys.pts.length > 0) {
      started = performance.now();
      const packets = await lazy.readAt(picture.id, keys.pts[keys.pts.length >> 1], 30);
      early.readAtMs = performance.now() - started;
      early.readAtPackets = packets.length;
    }
    started = performance.now();
    early.firstPackets = (await lazy.read(picture.id, 0, 60)).length;
    early.firstPacketsMs = performance.now() - started;
  }
  lazy.close();
  started = performance.now();
  const demuxer = await sublime.openDemuxer(blob);
  const said = { bytes: blob.size, ...early, openMs: performance.now() - started, moduleMB: memory(), tracks: [] };
  for (const track of demuxer.tracks) {
    const timed = { id: track.id, codec: track.codec };
    let index;
    for (const flags of ["container", "keys", "all"]) {
      started = performance.now();
      index = await demuxer.index(track.id, { flags });
      timed[`${flags}Ms`] = performance.now() - started;
    }
    timed.samples = index.count;
    timed.sync = index.keyframes.length;
    // A minute's packets a call, as a decoder is fed.
    const span = Math.min(index.count, 20000);
    let bytes = 0;
    started = performance.now();
    for (let first = 0; first < span; first += 60) {
      for (const packet of await demuxer.read(track.id, first, Math.min(60, span - first))) {
        bytes += packet.data.length;
      }
    }
    const seconds = (performance.now() - started) / 1000;
    timed.packetsASecond = Math.round(span / seconds);
    timed.megabytesASecond = Math.round(bytes / seconds / (1 << 20));
    said.tracks.push(timed);
  }
  said.moduleAfterMB = memory();
  demuxer.close();
  return said;
}

export async function run({ name, loader, mode }) {
  const sublime = await load(loader);
  const blob = await (await fetch(`/files/${name}`)).blob();
  if (mode === "time") {
    return time(sublime, blob);
  }
  const started = performance.now();
  const demuxer = await sublime.openDemuxer(blob);
  const openMs = performance.now() - started;
  const tracks = [];
  for (const track of demuxer.tracks) {
    const began = performance.now();
    const index = await demuxer.index(track.id);
    const said = { id: track.id, codec: track.codecString, samples: index.count, indexMs: performance.now() - began, flagsFrom: index.flagsFrom };
    if (!track.codecString) {
      // A codec WebCodecs has no name for.
      said.supported = false;
    } else if (track.kind === "video") {
      const config = { codec: track.codecString, codedWidth: track.codedWidth, codedHeight: track.codedHeight, description: track.description ?? undefined };
      said.supported = (await VideoDecoder.isConfigSupported(config)).supported;
      if (said.supported) {
        said.whole = await decodeVideo(demuxer, track, index, 0, "key");
        // From each later key: a sync sample (flag 1) decodes everything
        // from it on; an open key (flag 2) is tried as a key chunk too,
        // to see what the browser makes of it.
        said.keys = [];
        for (let sample = 1; sample < index.count; sample += 1) {
          if (index.flags[sample] & 3) {
            const flag = index.flags[sample] & 3;
            said.keys.push({ sample, flag, ...(await decodeVideo(demuxer, track, index, sample, "key")) });
          }
        }
      }
    } else if (track.kind === "audio") {
      const config = { codec: track.codecString, sampleRate: track.sampleRate, numberOfChannels: track.channels, description: track.description ?? undefined };
      said.supported = (await AudioDecoder.isConfigSupported(config)).supported;
      if (said.supported) {
        said.whole = await decodeAudio(demuxer, track, index);
      }
    }
    tracks.push(said);
  }
  demuxer.close();
  return { openMs, tracks };
}

if (typeof WorkerGlobalScope !== "undefined" && self instanceof WorkerGlobalScope) {
  self.onmessage = async ({ data }) => {
    try {
      self.postMessage({ result: await run(data) });
    } catch (error) {
      self.postMessage({ result: { error: `${error.name}: ${error.message}` } });
    }
  };
}
