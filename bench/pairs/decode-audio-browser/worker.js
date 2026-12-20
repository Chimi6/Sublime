// The worker side of page.html: the fast module on the plain loader, as a
// page would run it off its main thread.
import { Sublime } from "/wasm/sublime.js";
import * as code from "/wasm/sublime-decode.js";

const now = () => performance.now();

/** The loader's decode calls with the time spent in each. */
function timed(sublime, stages) {
  const backend = code.exportsDecodeBackend(() => sublime.exports);
  const wrapped = {};
  for (const [name, call] of Object.entries(backend)) {
    wrapped[name] = (...args) => {
      const started = now();
      const answer = call(...args);
      stages[name] = (stages[name] ?? 0) + now() - started;
      return answer;
    };
  }
  return wrapped;
}

self.onmessage = async ({ data: { name, mode } }) => {
  try {
    const sublime = await Sublime.load(new URL("/module/sublime-fast.wasm", location.href));
    const blob = await (await fetch(`/files/${name}`)).blob();
    if (mode === "reads") {
      // The ways a worker can read a Blob a slice at a time, each over the
      // whole file: ms for each, at 1 and 4 MiB.
      const timings = {};
      for (const size of [1 << 20, 4 << 20]) {
        for (const way of ["arrayBuffer", "byob", "fileReaderSync"]) {
          const began = now();
          let buffer = new ArrayBuffer(size);
          for (let offset = 0; offset < blob.size; offset += size) {
            const slice = blob.slice(offset, Math.min(blob.size, offset + size));
            if (way === "arrayBuffer") {
              await slice.arrayBuffer();
            } else if (way === "fileReaderSync") {
              new FileReaderSync().readAsArrayBuffer(slice);
            } else {
              const reader = slice.stream().getReader({ mode: "byob" });
              let filled = 0;
              for (;;) {
                const { value, done } = await reader.read(new Uint8Array(buffer, filled, size - filled));
                if (value) {
                  buffer = value.buffer;
                  filled += value.byteLength;
                }
                if (done || filled === size) break;
              }
              reader.releaseLock();
            }
          }
          timings[`${way}-${size >> 20}MiB`] = Math.round(now() - began);
        }
      }
      self.postMessage({ ms: 0, stages: timings });
      return;
    }
    const started = now();
    let frames = 0;
    let chunks = 0;
    let summary;
    let channels = null;
    let sampleRate = 0;
    const stages = {};
    // Where a decoding that stalls stopped, in the browser's log.
    const heartbeat = setInterval(() => console.log(`decoding: ${chunks} chunks at ${Math.round(now() - started)} ms`), 5000);
    if (mode === "copy") {
      const info = await sublime.probeAudio(blob);
      sampleRate = info.sampleRate;
      let room = info.frames ?? Math.ceil((info.duration ?? 60) * info.sampleRate * 1.05);
      channels = Array.from({ length: info.channels }, () => new Float32Array(room));
      summary = await sublime.decodeAudio(blob, {
        onChunk(chunk) {
          const length = chunk.channels[0].length;
          if (frames + length > room) {
            room = Math.ceil((frames + length) * 1.25);
            channels = channels.map((old) => {
              const grown = new Float32Array(room);
              grown.set(old.subarray(0, frames));
              return grown;
            });
          }
          chunk.channels.forEach((samples, index) => channels[index].set(samples, frames));
          frames += length;
          chunks += 1;
        },
      });
      channels = channels.map((channel) => channel.slice(0, frames));
    } else if (mode === "stages") {
      let consumer = 0;
      summary = await code.decodeAudio(timed(sublime, stages), blob, {
        onChunk(chunk) {
          const at = now();
          frames += chunk.channels[0].length;
          chunks += 1;
          consumer += now() - at;
        },
      });
      stages.consumer = consumer;
    } else {
      summary = await sublime.decodeAudio(blob, {
        onChunk(chunk) {
          frames += chunk.channels[0].length;
          chunks += 1;
        },
      });
    }
    const ms = now() - started;
    clearInterval(heartbeat);
    if (mode === "stages") {
      // What is not in a call: the reads of the Blob and the loader's own work.
      stages.readAndRest = ms - Object.values(stages).reduce((sum, value) => sum + value, 0);
    }
    const result = { ms, frames, chunks, read: summary.read, held: summary.held, codec: summary.codec, sampleRate: sampleRate || summary.sampleRate, stages, memory: sublime.exports.memory.buffer.byteLength };
    if (channels) {
      result.channels = channels;
      self.postMessage(result, channels.map((channel) => channel.buffer));
    } else {
      self.postMessage(result);
    }
  } catch (error) {
    self.postMessage({ error: String(error && error.stack || error) });
  }
};
