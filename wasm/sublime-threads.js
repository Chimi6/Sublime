// Sublime with threads: `sublime-threads.wasm` and the workers it runs on.
// The same converter as `sublime.js` drives, with the image readers and
// writers on several threads, as on the command line; the same bytes come
// out. No bundler and no dependencies; an ES module for a page, a worker,
// or node. Its other half is `sublime-threads-worker.js`, beside it.
//
//   import { SublimeThreads } from "./sublime-threads.js";
//   const sublime = await SublimeThreads.load(new URL("./sublime-threads.wasm", import.meta.url));
//   const result = await sublime.convert(bytes, "png", "jpeg", { quality: 85 });
//
// The API is `Sublime`'s with every method asynchronous: the conversion
// runs in a worker (it waits for its threads, and a page's main thread may
// not wait), so each call is a message there and back. Pixels in hand go
// the same way:
//
//   const img = ctx.getImageData(0, 0, w, h);
//   const out = await sublime.encodeRGBA(img.width, img.height, img.data, "png", { effort: "fast" });
//
// One difference: `result.bytes` is always a copy. `copy: false` is
// accepted and changes nothing (see `convert`).
//
// Threads need shared memory, which a browser gives only to a page that is
// cross-origin isolated: served with
//
//   Cross-Origin-Opener-Policy: same-origin
//   Cross-Origin-Embedder-Policy: require-corp      (or credentialless)
//
// Without them (`crossOriginIsolated` false, or no `SharedArrayBuffer`),
// `load` falls back: it loads `sublime-fast.wasm`, or failing that
// `sublime.wasm`, from beside the threaded module and runs it in one
// worker behind the same API. A threaded bundle falls back to the same
// bundle: `sublime-images-heic-threads.wasm` to
// `sublime-images-heic-fast.wasm`, then `sublime-images-heic.wasm`
// (`fallbackNames`; `options.fallback` names others). `sublime.threaded` says which happened and
// `sublime.module` which file is running.
//
// Workers. `threads` is how many threads convert at once:
// `navigator.hardwareConcurrency`, at most 8 unless `options.threads` says
// otherwise (1 to 32). `load` starts `2 * threads + 3` workers and resolves
// when all are ready: one holds the conversion, and the pool is
// `2 * threads + 2`, each asleep until the module starts a thread (a
// reader and a writer run at once, and each may use every thread, so twice
// the count can be busy). They are started beforehand because a thread
// that is busy converting cannot wait for a browser to start a worker.
// Should a conversion still find the whole pool busy, the page starts one
// more worker for it (the thread waits some tens of milliseconds, once;
// the worker stays), up to `2 * pool + 16` in all; with the default pool
// that has not been seen to happen. With the fallback there is one worker.
//
// Media: `remux` (a stream copy of a file that stays where it is, as a
// Blob of its slices) and `createMuxer` (WebCodecs chunks in, an MP4 out
// a piece at a time) are `Sublime`'s, with `addChunk` and `finish`
// asynchronous; neither uses threads (they copy and index, and compute
// nothing), and neither blocks the page. Their code is `sublime-media.js`,
// which `load` imports for a module that has the video and audio
// containers (the full modules and the bundles with the media family):
// ship it beside this file with those. A bundle without media never asks
// for it.
//
// A conversion that traps, on any thread, cannot be continued: every worker
// is ended, the memory dropped, and both are made again from the compiled
// module. That call returns `status: "failed"` with `crashed: true`; later
// calls wait for the new workers and then run. Fonts are gone with the
// memory: add them again.

const NO_MEDIA = "video and audio containers are not in this build: remux, probe, openDemuxer and createMuxer come with the media family";
const NO_DECODE = "audio is not decoded in this build: decodeAudio and probeAudio come with the audio family";
const NO_ENCODER = "there is no AAC encoder in this build: createAudioEncoder comes with the audio or the media family";

const NO_ANIMATION = "animations are not in this build: openAnimation and createAnimationEncoder come with the animation family";

const MODULE_NAMES = ["sublime-threads.wasm", "sublime-fast.wasm", "sublime.wasm"];

/**
 * The files a threaded module falls back to, by its file name: the same
 * build without threads, fast and then small. `sublime-threads.wasm`
 * gives `["sublime-fast.wasm", "sublime.wasm"]`, a bundle's
 * `sublime-<bundle>-threads.wasm` gives `sublime-<bundle>-fast.wasm` and
 * `sublime-<bundle>.wasm`; a name of neither shape gives the full ones.
 */
export function fallbackNames(threadedName) {
  const bundle = /^sublime(-.+)?-threads\.wasm$/.exec(threadedName);
  const part = bundle && bundle[1] ? bundle[1] : "";
  return [`sublime${part}-fast.wasm`, `sublime${part}.wasm`];
}

/** Threads by default at most; `options.threads` may ask for more. */
export const DEFAULT_MOST_THREADS = 8;
/** Threads at most, whatever is asked. */
export const MOST_THREADS = 32;

const PAGE = 65536;
/** The words of the control block before the pool's slots, and per slot. */
const SLOTS = 8;
const SLOT_WORDS = 4;

/**
 * Bytes of decoded audio the conversion worker may have sent ahead of
 * the caller: it stops there until the caller takes a chunk. 8 MiB is 16
 * chunks of 65,536 stereo frames: enough that a page busy for tens of
 * milliseconds at a time takes a dozen chunks whenever it is free.
 */
const DECODE_AHEAD = 8 << 20;

const inNode = typeof process === "object" && Boolean(process.versions && process.versions.node)
  && typeof window === "undefined" && typeof importScripts !== "function";

export class SublimeThreads {
  /**
   * `source` is a URL, a Response, an ArrayBuffer, or a Uint8Array of
   * `sublime-threads.wasm`. `options`:
   *
   * - `threads`: how many threads convert at once. Default
   *   `navigator.hardwareConcurrency`, at most 8; 1 to 32 when given.
   * - `pool`: how many pool workers to start. Default `2 * threads + 2`.
   * - `worker`: the URL of `sublime-threads-worker.js`. Default: beside
   *   this file. It must be of the page's origin.
   * - `fallback`: what to load where threads cannot run, in order: URLs,
   *   Responses, or bytes of `sublime-fast.wasm` and `sublime.wasm`.
   *   Default: beside `source` when it is a URL, the same build without
   *   threads (`fallbackNames`: a bundle's own fast and small files, the
   *   full ones for `sublime-threads.wasm`). `false` (or nothing to fall
   *   back to) makes `load` reject instead.
   * - `maximumMemory`: the most bytes the shared memory may grow to.
   *   Default 4 GiB, halved until the engine grants the reservation.
   */
  static async load(source, options = {}) {
    const sublime = new SublimeThreads();
    await sublime.#load(source, options);
    return sublime;
  }

  /** Whether threads can run here: shared memory, on an isolated page. */
  static supported() {
    if (typeof SharedArrayBuffer === "undefined" || typeof Atomics === "undefined") {
      return false;
    }
    if (typeof crossOriginIsolated !== "undefined" && !crossOriginIsolated) {
      return false;
    }
    try {
      return new WebAssembly.Memory({ initial: 1, maximum: 1, shared: true }).buffer instanceof SharedArrayBuffer;
    } catch {
      return false;
    }
  }

  /** True with the threaded module; false after the fallback. */
  threaded = false;
  /** How many threads convert at once (1 without threads). */
  threads = 1;
  /** How many workers were started: the conversion's and the pool. */
  workers = 0;
  /** The file running: "sublime-threads.wasm", or the fallback's name ("" when it was given as bytes). */
  module = "";

  #compiled = null;
  #mediaCode = null;
  #decodeCode = null;
  #hasDecode = false;
  #pagesCode = null;
  #hasEncoder = false;
  #animationCode = null;
  #remuxing = Promise.resolve();
  #limits = null;
  #maximumMemory = 0;
  #workerUrl = null;
  #Worker = null;
  #memory = null;
  #pool = [];
  #converter = null;
  #starting = null;
  #queue = Promise.resolve();
  #pending = null;
  #nextId = 0;
  #closed = false;
  #generation = 0;
  #poolSize = 0;
  #grow = null;
  #started = false;
  /** Audio decodings under way on the conversion worker: each's message handler, by its number. */
  #streams = new Map();
  #nextStream = 0;

  async #load(source, options) {
    this.#workerUrl = options.worker ?? new URL("./sublime-threads-worker.js", import.meta.url);
    if (inNode) {
      // The name is put together here so that a bundler does not go looking for it.
      this.#Worker = (await import(["node", "worker_threads"].join(":"))).Worker;
    }
    this.#maximumMemory = options.maximumMemory ?? 4 * 1024 * 1024 * 1024;
    if (SublimeThreads.supported()) {
      const bytes = await read(source);
      this.#compiled = await WebAssembly.compile(bytes);
      this.#limits = memoryLimits(new Uint8Array(bytes));
      this.threaded = true;
      this.threads = threadCount(options.threads);
      this.#poolSize = Math.max(1, Math.floor(Number(options.pool ?? 2 * this.threads + 2)));
      this.module = nameOf(source, MODULE_NAMES[0]);
    } else {
      await this.#fallBack(source, options.fallback);
    }
    // `sublime-media.js`, only for a module with the video and audio
    // containers: a bundle without the media family never asks for it.
    if (WebAssembly.Module.exports(this.#compiled).some((entry) => entry.name === "mux_open")) {
      this.#mediaCode = await import("./sublime-media.js");
    }
    // `sublime-decode.js`, for a module with the audio family (decoding)
    // or the media family (the AAC encoder).
    const exported = WebAssembly.Module.exports(this.#compiled).map((entry) => entry.name);
    this.#hasDecode = exported.includes("decode_open");
    this.#hasEncoder = exported.includes("aac_open");
    if (this.#hasDecode || this.#hasEncoder) {
      this.#decodeCode = await import("./sublime-decode.js");
    }
    // `sublime-trace.js`, for a module with the svg family.
    if (exported.includes("trace_open")) {
      this.#traceCode = await import("./sublime-trace.js");
    }
    // `sublime-animation.js`, for a module with the animation family.
    if (exported.includes("anim_open")) {
      this.#animationCode = await import("./sublime-animation.js");
    }
    // `sublime-pdf.js`, for a module that draws PDF pages.
    if (exported.includes("pdf_open")) {
      this.#pagesCode = await import("./sublime-pdf.js");
    }
    this.#starting = this.#start();
    await this.#starting;
  }

  #traceCode = null;

  /**
   * Holds a picture on the conversion worker to trace it into SVG as its
   * options change; `Sublime.openTracer`. Each step of a run is a call of
   * its own, so other calls go between them and a stale run ends at the
   * next. Rejects, as `trace` does, after a crash: open the picture again.
   */
  async openTracer(input, from) {
    if (!this.#traceCode) {
      throw new Error("pictures are not traced in this build: openTracer comes with the svg family");
    }
    const generation = this.#generation;
    const backend = { asynchronous: true };
    for (const kind of ["traceOpen", "traceOpenPixels", "traceBegin", "traceStep", "traceClose"]) {
      backend[kind] = (fields) => this.#alone(() => {
        if (generation !== this.#generation) {
          throw new Error("Sublime was reloaded after a crash; open the picture again");
        }
        return this.#send(kind, fields);
      });
    }
    return this.#traceCode.openTracer(backend, input, from);
  }

  /**
   * Opens a PDF to draw its pages from; `Sublime.openPdf`, the same but
   * for where it runs: each step of a drawing is a message to the worker
   * and back, so the page never waits, and other calls run between them.
   */
  async openPdf(bytes) {
    if (!this.#pagesCode) {
      throw new Error("PDF pages are not drawn in this build: openPdf comes with the pdf-render family");
    }
    const given = bytesOf(bytes, "the PDF");
    let generation = null;
    // Handles are of the memory that gave them.
    const call = (kind, fields) => this.#alone(async () => {
      generation ??= this.#generation;
      if (generation !== this.#generation) {
        throw new Error("Sublime was reloaded after a crash; open the PDF again");
      }
      const answer = await this.#send(kind, fields);
      if (answer.code) {
        throw new Error(answer.message);
      }
      return answer;
    });
    const gone = () => generation !== null && generation !== this.#generation;
    const backend = {
      blocks: false,
      pdfOpen: async (input) => {
        const { handle, message } = await call("pdfOpen", { input: input.slice() });
        return { handle, pages: JSON.parse(message).pages };
      },
      pdfDraw: async (handle, page, options) => {
        const answer = await call("pdfDraw", { handle, page, options });
        return { handle: answer.handle, ...JSON.parse(answer.message) };
      },
      pdfStep: async (drawing) => {
        const { more, bytes: pixels, message } = await call("pdfStep", { handle: drawing });
        return more ? null : { bytes: pixels, losses: JSON.parse(message).losses };
      },
      pdfStop: async (drawing) => {
        if (!gone()) {
          await call("pdfStop", { handle: drawing });
        }
      },
      pdfClose: async (handle) => {
        if (!gone()) {
          await call("pdfClose", { handle });
        }
      },
    };
    return this.#pagesCode.openPdf(backend, given);
  }

  /** Without threads: the first of the unthreaded modules that compiles. */
  async #fallBack(source, fallback) {
    const why = "threads need SharedArrayBuffer, which a browser gives only to a cross-origin isolated page "
      + "(Cross-Origin-Opener-Policy: same-origin and Cross-Origin-Embedder-Policy: require-corp)";
    let candidates = fallback;
    if (candidates === undefined) {
      const located = typeof source === "string" || source instanceof URL;
      const base = located ? new URL(source, typeof location === "undefined" ? undefined : location.href) : null;
      candidates = base ? fallbackNames(nameOf(source, MODULE_NAMES[0])).map((name) => new URL(name, base)) : [];
    }
    if (!candidates || !candidates.length) {
      throw new Error(`Sublime's threaded module cannot run here and there is no fallback: ${why}`);
    }
    let last = null;
    for (const candidate of candidates) {
      try {
        // The fast module does not compile without SIMD; the small one does.
        this.#compiled = await WebAssembly.compile(await read(candidate));
        this.module = nameOf(candidate, "");
        return;
      } catch (error) {
        last = error;
      }
    }
    throw new Error(`Sublime's threaded module cannot run here (${why}) and no fallback loaded: ${last.message}`);
  }

  /** The memory, the conversion worker, and the pool; resolves when all are ready. */
  async #start() {
    this.#generation += 1;
    this.#started = false;
    const workers = [];
    const ready = [];
    const first = { role: "converter", module: this.#compiled };
    if (this.threaded) {
      // A reader and a writer run at once and each may start `threads`
      // threads (the PNG reader one more), so twice that many can be busy.
      // Slots for as many again and more, should a conversion ever want them.
      const slots = 2 * this.#poolSize + 16;
      this.#memory = sharedMemory(this.#limits, this.#maximumMemory);
      const controlBuffer = new SharedArrayBuffer(4 * (SLOTS + SLOT_WORDS * slots));
      Object.assign(first, { memory: this.#memory, controlBuffer, slots, threads: this.threads });
      this.#grow = () => {
        const slot = workers.length;
        if (slot >= slots) {
          return null;
        }
        const worker = this.#worker();
        workers.push(worker);
        worker.post({ role: "pool", module: this.#compiled, memory: this.#memory, controlBuffer, slots, slot });
        this.workers = workers.length + 1;
        return worker;
      };
    }
    const converter = this.#worker();
    converter.post(first);
    this.#pool = workers;
    this.#converter = converter;
    this.workers = 1;
    try {
      // The conversion worker's instance must be the module's first on
      // this memory: the first instance to start is the one that writes
      // the data into the memory, and the only one whose thread-local
      // storage is the copy written with it (a pool worker's is made for
      // each thread it runs). Were a pool worker to start first, the
      // conversion worker's thread-locals would lie at address zero and
      // start as zeros whatever they were declared as. So the pool
      // starts once the conversion worker is ready.
      await converter.ready;
      if (this.threaded) {
        for (let slot = 0; slot < this.#poolSize; slot += 1) {
          ready.push(this.#grow().ready);
        }
      }
      await Promise.all(ready);
    } catch (error) {
      this.#end();
      throw error;
    }
    // In node, workers asleep do not keep the process alive; a call in
    // flight does (`#alone`).
    for (const worker of [...workers, converter]) {
      worker.hold(false);
    }
    this.#started = true;
  }

  /** One worker, in a browser or node, with its first "ready" as a promise. */
  #worker() {
    let settle;
    const ready = new Promise((resolve, reject) => {
      settle = { resolve, reject };
    });
    const generation = this.#generation;
    const receive = (message) => {
      if (generation !== this.#generation) {
        // A worker of a memory already dropped.
        return;
      }
      if (message.kind === "ready") {
        settle.resolve();
      } else if (message.kind === "starved") {
        // Every pool worker is busy and a thread waits for one: one more,
        // while there are slots. It wakes the waiting thread when it is up.
        const worker = this.#grow?.();
        worker?.ready.then(() => worker.hold(false), () => {});
      } else if (message.kind === "crashed") {
        settle.reject(new Error(message.message));
        this.#crashed(message.message);
      } else if (message.kind === "decode") {
        this.#streams.get(message.stream)?.(message);
      } else if (message.kind === "progress") {
        // The call under way, as it goes: not its answer.
        if (this.#pending && this.#pending.id === message.id) {
          try {
            this.#pending.onProgress?.(message.fraction);
          } catch {
            // The page's callback is not the conversion's to fail.
          }
        }
      } else if (this.#pending && this.#pending.id === message.id) {
        const pending = this.#pending;
        this.#pending = null;
        pending.resolve(message);
      }
    };
    const failed = (error) => {
      if (generation !== this.#generation) {
        return;
      }
      // A script that did not load gives no message: say what to look at.
      const message = error && error.message ? error.message
        : `a worker failed (${this.#workerUrl}): the script must be of the page's origin and, on a cross-origin `
          + "isolated page, served with the page's Cross-Origin-Embedder-Policy header";
      settle.reject(new Error(message));
      this.#crashed(message);
    };
    let worker;
    if (this.#Worker) {
      worker = new this.#Worker(this.#workerUrl);
      worker.on("message", receive);
      worker.on("error", failed);
    } else {
      worker = new Worker(this.#workerUrl);
      worker.onmessage = (event) => receive(event.data);
      worker.onerror = (event) => {
        event.preventDefault?.();
        failed(event);
      };
    }
    // In node: kept alive while anything holds it (a call, a decoding).
    let holds = 0;
    return {
      ready,
      post: (message, transfer = []) => worker.postMessage(message, transfer),
      end: () => worker.terminate(),
      hold: (on) => {
        holds = Math.max(0, holds + (on ? 1 : -1));
        worker[holds ? "ref" : "unref"]?.();
      },
    };
  }

  /** A trap somewhere: nothing of this memory or these workers is used again. */
  #crashed(message) {
    if (!this.#started) {
      // While starting: `#start` fails, and is not tried again.
      return;
    }
    this.#end();
    const pending = this.#pending;
    this.#pending = null;
    if (!this.#closed) {
      this.#starting = this.#start();
      // A failure to start again is met by the next call, not left unhandled.
      this.#starting.catch(() => {});
    }
    pending?.reject(new Crash(message));
    this.#endStreams({ type: "crashed", message });
  }

  /** Every decoding under way is told it is over: the worker it ran on is gone. */
  #endStreams(message) {
    const streams = [...this.#streams.values()];
    this.#streams.clear();
    for (const deliver of streams) {
      deliver(message);
    }
  }

  #end() {
    this.#started = false;
    for (const worker of this.#pool) {
      worker.end();
    }
    this.#converter?.end();
    this.#pool = [];
    this.#grow = null;
    this.#converter = null;
    this.#memory = null;
  }

  /** Runs `steps` when every earlier caller's have finished: one conversion at a time. */
  #alone(steps) {
    const run = async () => {
      if (this.#closed) {
        throw new Error("this Sublime was closed");
      }
      await this.#starting;
      const converter = this.#converter;
      converter.hold(true);
      try {
        return await steps();
      } finally {
        converter.hold(false);
      }
    };
    const result = this.#queue.then(run, run);
    this.#queue = result.catch(() => {});
    return result;
  }

  /** One message to the conversion worker and its answer. Inside `#alone` only. */
  #send(kind, fields = {}, onProgress = null) {
    const id = (this.#nextId += 1);
    return new Promise((resolve, reject) => {
      this.#pending = { id, resolve, reject, onProgress };
      // The call's name and number last: no field of a call can take their place.
      this.#converter.post({ ...fields, kind, id });
    });
  }

  /** One call that is one message. */
  #call(kind, fields = {}) {
    return this.#alone(() => this.#send(kind, fields));
  }

  /** Resolves once the module can convert: after `load`, and again after a crash. */
  async ready() {
    await this.#starting;
  }

  /**
   * Converts `input` from one format id to another; what `Sublime.convert`
   * returns, as a promise:
   * `{ status, bytes, message, parts, warnings, losses, uncovered, error, crashed }`.
   * `options` are the same (`{ quality: 60, effort: "fast", width: 640, ... }`).
   * `input` is a Uint8Array, any other typed array or DataView, or an
   * ArrayBuffer; it is not changed or kept.
   *
   * `result.bytes` is always a copy the caller owns. `copy: false`, which
   * `Sublime` takes to return a view of the module's memory, is accepted
   * and has no effect here: that memory is shared with the workers, a
   * view of shared memory is refused by `Blob`, `fetch` and transfers in
   * browsers, and the bytes under it are the workers' to write over at
   * the next call, which this page's thread does not wait for. With the fallback the result comes from a worker by
   * message, already a copy.
   */
  async convert(input, from, to, options = {}) {
    return this.#converted("convert", bytesOf(input, "the input"), { from, to }, options);
  }

  /**
   * Writes pixels already in hand as an image, with no file format in
   * between; `Sublime.encodeRGBA`, as a promise:
   * `await sublime.encodeRGBA(img.width, img.height, img.data, "png")` for
   * a canvas's `ImageData`. The pixels are RGBA, four bytes a pixel, eight
   * bits a channel, alpha not premultiplied, rows from the top down with no
   * padding: `width * height * 4` bytes (anything else is `failed`), in a
   * Uint8ClampedArray, a Uint8Array, any other typed array or DataView, or
   * an ArrayBuffer. `to` is any image format that is written; `options`
   * and the result are `convert`'s, `copy: false` likewise without effect.
   * The pixels are written into the shared memory once, straight from the
   * array given (with the fallback they go to the worker by message).
   */
  async encodeRGBA(width, height, pixels, to, options = {}) {
    return this.#converted("encode", bytesOf(pixels, "the pixels"), { width, height, channels: 4, to }, options);
  }

  /** `encodeRGBA` for pixels without alpha: RGB, three bytes a pixel, `width * height * 3` bytes. */
  async encodeRGB(width, height, pixels, to, options = {}) {
    return this.#converted("encode", bytesOf(pixels, "the pixels"), { width, height, channels: 3, to }, options);
  }

  /**
   * Writes samples already in hand as an audio file, with no WAV made
   * first; `Sublime.encodeAudio`, as a promise:
   * `await sublime.encodeAudio(audioBuffer, null, "mp3", { quality: 80 })`,
   * or `"m4a"` and `"aac"` for AAC (`{ quality }` or `{ bitrate }` too).
   * `pcm` is an `AudioBuffer`, an array of Float32Arrays (one a channel),
   * or one Float32Array or Int16Array of interleaved frames with
   * `spec = { sampleRate, channels }` (`planar: true` for a Float32Array
   * holding a channel after another). `to`, `options` and the result are
   * `convert`'s. `options.onProgress(fraction)` is called with how far the
   * encoding has come, 0 to 1, once each whole percent at most, as a
   * message from the worker that encodes (`convert` takes it too: how
   * much of its input was read).
   */
  async encodeAudio(pcm, spec, to, options = {}) {
    const { bytes, kind, sampleRate, channels } = samplesOf(pcm, spec);
    // `form`, not `kind`: a message's `kind` is the name of the call.
    return this.#converted("encodeAudio", bytes, { sampleRate, channels, form: kind, to }, options);
  }

  /**
   * The shared memory's buffer, long enough to hold `end`. A worker grows
   * the memory and this thread's `memory.buffer` can still be the shorter
   * one of before; growing by nothing brings it up to date.
   */
  #reaching(end) {
    if (end > this.#memory.buffer.byteLength) {
      this.#memory.grow(0);
    }
    return this.#memory.buffer;
  }

  /** `convert` and the pixel encoders: bytes in, a result out. */
  async #converted(kind, input, fields, options) {
    // `copy` is `Sublime`'s; the result here is always a copy (see `convert`).
    const { copy: _copy, onProgress, subtitles, ...flags } = options;
    const progress = typeof onProgress === "function" ? onProgress : null;
    // A name goes as it was given: the module reads `noAudio` and
    // `"no-audio"` as the command line's `--no-audio` (see `Sublime`).
    const lines = Object.entries(flags).map(([key, value]) => `${key}=${value}`);
    // As `Sublime.convert` puts subtitle files in.
    const files = this.#mediaCode ? this.#mediaCode.subtitleLines(subtitles) : subtitles?.length > 0 && "subtitles=files";
    const optionText = [...lines, files].filter(Boolean).join("\n");
    const run = async () => {
      let result;
      if (this.threaded) {
        // Straight into the shared memory, and the result straight out of
        // it: one copy each way and none through a message.
        const { pointer } = await this.#send("alloc", { length: input.length });
        new Uint8Array(this.#reaching(pointer + input.length), pointer, input.length).set(input);
        result = await this.#send(kind, {
          ...fields, inputPointer: pointer, inputLength: input.length, options: optionText, progress: Boolean(progress),
        }, progress);
        if (result.outputLength !== undefined) {
          const end = result.outputPointer + result.outputLength;
          result.bytes = new Uint8Array(this.#reaching(end), result.outputPointer, result.outputLength).slice();
        }
      } else {
        // A message clones the whole buffer under a view: send the view's
        // own bytes when it is a part of a larger buffer, or of a shared one.
        const whole = input.byteLength === input.buffer.byteLength && input.buffer instanceof ArrayBuffer;
        result = await this.#send(kind, { ...fields, input: whole ? input : input.slice(), options: optionText, progress: Boolean(progress) }, progress);
      }
      return result;
    };
    let result;
    try {
      result = await this.#alone(run);
    } catch (error) {
      if (!(error instanceof Crash)) {
        throw error;
      }
      return {
        status: "failed",
        bytes: new Uint8Array(0),
        message: `the conversion crashed (${error.message}); Sublime was reloaded`,
        parts: 0,
        warnings: [],
        losses: [],
        uncovered: null,
        error: null,
        crashed: true,
      };
    }
    const { losses, uncovered, error = null } = result.report ? JSON.parse(result.report) : { losses: [], uncovered: null };
    return {
      status: result.status,
      bytes: result.bytes,
      message: result.message,
      parts: result.parts,
      warnings: result.warnings ? result.warnings.split("\n") : [],
      losses,
      uncovered,
      error,
      crashed: false,
    };
  }

  /**
   * Copies a media file between containers without decoding or holding
   * it; `Sublime.remux`, with the same arguments and result. The rounds
   * that gather the file's index, or that read a file without one
   * through (Matroska, WebM, Ogg, MPEG-TS: a round a slice of four
   * megabytes), run one conversion-queue turn each, so other calls may
   * come between them, but not another `remux`.
   */
  async remux(source, from, to, options = {}) {
    if (!this.#mediaCode) {
      return {
        status: "unknown-format", message: NO_MEDIA, warnings: [], losses: [], error: null, crashed: false, pieces: [], size: 0, blob: null,
      };
    }
    const { remux } = this.#mediaCode;
    // A copy read through a second time (`writeTo` without a `Blob`)
    // takes its turn like a first.
    const later = (work) => {
      const turn = this.#remuxing.then(work);
      this.#remuxing = turn.catch(() => {});
      return turn;
    };
    const turn = this.#remuxing.then(async () => {
      try {
        return await remux(this.#media(), source, from, to, options, later);
      } catch (error) {
        if (!(error instanceof Crash)) {
          throw error;
        }
        return {
          status: "failed",
          message: `the copy crashed (${error.message}); Sublime was reloaded`,
          warnings: [],
          losses: [],
          error: null,
          crashed: true,
          pieces: [],
          size: 0,
          blob: null,
        };
      }
    });
    this.#remuxing = turn.catch(() => {});
    return turn;
  }

  /** What a media file holds, from its index alone; `Sublime.probe`. */
  async probe(source) {
    const { probe } = this.#code();
    const turn = this.#remuxing.then(() => probe(this.#media(), source));
    this.#remuxing = turn.catch(() => {});
    return turn;
  }

  /**
   * Opens a video or audio file for its packets; `Sublime.openDemuxer`,
   * with the same arguments and result. The index is read and held on
   * the conversion worker, a call a message; the packets are read from
   * the source on this thread and never go to the worker.
   */
  async openDemuxer(source, options = {}) {
    return this.#code().openDemuxer(this.#media(), source, options);
  }

  /**
   * A push muxer; `Sublime.createMuxer`, with the same options. Its
   * `addChunk`, `addVideoChunk`, `addAudioChunk` and `finish` return
   * promises: chunks are taken in the order of the calls whether or not
   * each is awaited, their times go to the worker a few hundred at a
   * time, and a failure rejects the call that met it, every later one,
   * and `finish`. With `layout: "fragmented"`, and for WebM and
   * Matroska, the chunks' bytes go to the worker too; otherwise they
   * are written from here and never leave the page's thread.
   */
  createMuxer(format, options = {}) {
    const { Muxer } = this.#code();
    return new Muxer(this.#media(), format, options);
  }

  /**
   * Decodes an audio file to samples a chunk at a time without holding
   * it, on the conversion worker; `Sublime.decodeAudio`. Each chunk's
   * channels come from the worker in one transferred buffer, a
   * `Float32Array` view of it a channel.
   */
  decodeAudio(source, options = {}) {
    return this.#decoding().decodeAudio(this.#decodeBackend(), source, options);
  }

  /** What an audio file is, without decoding it; `Sublime.probeAudio`. */
  async probeAudio(source, options = {}) {
    return this.#decoding().probeAudio(this.#decodeBackend(), source, options);
  }

  /** What a video decoder config says of its stream; `Sublime.parseVideoConfig`, as a promise. */
  async parseVideoConfig(codec, description) {
    return this.#code().parseVideoConfig(this.#media(), codec, description);
  }

  /** The `description` a stream's first key frame implies; `Sublime.videoDescription`, as a promise. */
  async videoDescription(codec, keyFrame) {
    return this.#code().videoDescription(this.#media(), codec, keyFrame);
  }

  /** Whether two streams go in one track, from their parsed configs; `Sublime.compatible`. */
  compatible(first, second) {
    return this.#code().compatible(first, second);
  }

  /** One `avcC` for two H.264 streams; `Sublime.joinDescriptions`. */
  joinDescriptions(source, encoder) {
    return this.#code().joinDescriptions(source, encoder);
  }

  /** The NAL unit helpers, as plain functions; `Sublime.bitstream`. */
  get bitstream() {
    const { annexBToLengthPrefixed, lengthPrefixedToAnnexB, parameterSets, insertParameterSets, stripUnits, renumberPps } = this.#code();
    return { annexBToLengthPrefixed, lengthPrefixedToAnnexB, parameterSets, insertParameterSets, stripUnits, renumberPps };
  }

  /** The most bytes a fast-start MP4's index takes; `Sublime.estimateIndexBytes`. */
  estimateIndexBytes(options) {
    return this.#code().estimateIndexBytes(options);
  }

  /**
   * A streaming audio encoder, on the conversion worker;
   * `Sublime.createAudioEncoder`. Returns a promise of the encoder, whose
   * `encode` and `finish` return promises (taken in order whether or not
   * each is awaited).
   */
  createAudioEncoder(codec, options = {}) {
    const call = (kind, fields) => this.#call(kind, fields);
    const backend = {
      asynchronous: true,
      aacOpen: (sampleRate, channels, options) => call("aacOpen", { sampleRate, channels, options }),
      aacEncode: (handle, bytes, frames) => call("aacEncode", { handle, bytes, frames }),
      aacFinish: (handle) => call("aacFinish", { handle }),
      aacClose: (handle) => {
        call("aacClose", { handle }).catch(() => {});
      },
    };
    return Promise.resolve().then(() => {
      if (!this.#hasEncoder) {
        throw new Error(NO_ENCODER);
      }
      return this.#decodeCode.createAudioEncoder(backend, codec, options);
    });
  }

  /** The module's animation calls on the conversion worker, for what is opened on the memory there is now. */
  #animationBackend() {
    if (!this.#animationCode) {
      throw new Error(NO_ANIMATION);
    }
    const generation = this.#generation;
    const call = (kind, fields) => {
      if (generation !== this.#generation) {
        return Promise.reject(new Error("Sublime was reloaded after a crash; open the animation or the encoder again"));
      }
      return this.#call(kind, fields);
    };
    return {
      asynchronous: true,
      animOpen: (bytes, maxPixels) => call("animOpen", { bytes, maxPixels }),
      animNext: (handle) => call("animNext", { handle }),
      animRewind: (handle) => call("animRewind", { handle }),
      animClose: (handle) => {
        call("animClose", { handle }).catch(() => {});
      },
      framesOpen: (settings) => call("framesOpen", { settings }),
      framesObserve: (handle, bytes) => call("framesObserve", { handle, bytes }),
      framesAdd: (handle, bytes, fraction, changed) => call("framesAdd", { handle, bytes, fraction, changed }),
      framesFinish: (handle) => call("framesFinish", { handle }),
      framesClose: (handle) => {
        call("framesClose", { handle }).catch(() => {});
      },
    };
  }

  /**
   * Opens an animation for its frames, on the conversion worker;
   * `Sublime.openAnimation`. Resolves to the `Animation`, whose `nextFrame`
   * and `rewind` return promises (`for await` goes over the frames).
   */
  async openAnimation(bytes, options = {}) {
    await this.#starting;
    const backend = this.#animationBackend();
    return this.#animationCode.openAnimation(backend, bytesOf(bytes, "the animation"), options);
  }

  /**
   * An encoder of frames, on the conversion worker;
   * `Sublime.createAnimationEncoder`. Resolves to the `AnimationEncoder`,
   * whose `addFrame` and `finish` return promises, taken in order whether
   * or not each is awaited; each frame is copied when it is given.
   */
  async createAnimationEncoder(format, options = {}) {
    await this.#starting;
    const backend = this.#animationBackend();
    return this.#animationCode.createAnimationEncoder(backend, format, options);
  }

  /** `sublime-decode.js`, or that the module has no audio family. */
  #decoding() {
    if (!this.#hasDecode) {
      throw new Error(NO_DECODE);
    }
    return this.#decodeCode;
  }

  /** The decodings' way to the conversion worker: each runs there whole, as a stream. */
  #decodeBackend() {
    const code = this.#decoding();
    return { stream: (source, settings, probe) => this.#decodeStream(code, source, settings, probe) };
  }

  /**
   * One decoding, run on the conversion worker from start to end: the
   * worker reads a `Blob` itself (anything else is read here, a range at
   * a time as the worker asks), decodes, and sends each chunk in a buffer
   * of its own, transferred, at most `DECODE_AHEAD` bytes of them before
   * the caller takes them. No step waits for this thread, beyond taking chunks and
   * the reads of a source that is not a `Blob`, and calls made meanwhile
   * (`convert`, ...) run between its steps. Yields what `sublime-decode.js`'s
   * `run` yields.
   */
  async *#decodeStream(code, source, { start: from, end, chunkFrames, track }, probe) {
    if (this.#closed) {
      throw new Error("this Sublime was closed");
    }
    await this.#starting;
    const converter = this.#converter;
    const id = (this.#nextStream += 1);
    const arrived = [];
    let wake = null;
    this.#streams.set(id, (message) => {
      arrived.push(message);
      wake?.();
      wake = null;
    });
    let read = null;
    let finished = false;
    converter.hold(true);
    try {
      const opening = { kind: "decodeStart", stream: id, source: null, length: source.size, start: from, end, chunkFrames, probe, track, ahead: DECODE_AHEAD };
      let sent = false;
      if (typeof Blob !== "undefined" && source instanceof Blob) {
        try {
          // The worker reads it: the bytes never come through here.
          converter.post({ ...opening, source });
          sent = true;
        } catch {
          // A Blob that cannot be sent (node's of a file): read here.
        }
      }
      if (!sent) {
        read = code.reader(source);
        converter.post(opening);
      }
      let channels = 0;
      let sampleRate = 0;
      for (;;) {
        if (!arrived.length) {
          await new Promise((resolve) => {
            wake = resolve;
          });
          continue;
        }
        const message = arrived.shift();
        if (message.type === "need") {
          // A source that is not a Blob: read here, the bytes sent over.
          let bytes;
          try {
            bytes = (await read(message.offset, message.length)).slice();
          } catch (error) {
            converter.post({ kind: "decodeBytes", stream: id, bytes: null });
            throw error;
          }
          converter.post({ kind: "decodeBytes", stream: id, bytes }, [bytes.buffer]);
        } else if (message.type === "info") {
          const info = JSON.parse(message.message);
          channels = info.channels;
          sampleRate = info.sampleRate;
          yield { info };
        } else if (message.type === "chunk") {
          // Taken: the worker may make one more.
          converter.post({ kind: "decodeTaken", stream: id });
          const chunk = { channels: code.channelsOf(message.buffer, channels, message.frames), buffer: message.buffer, sampleRate, frameOffset: message.at };
          yield { chunk };
        } else if (message.type === "done") {
          finished = true;
          yield { done: { read: message.read, held: message.held, ...code.saidOf(message.message) } };
          return;
        } else if (message.type === "failed") {
          finished = true;
          throw code.failure(message.message);
        } else if (message.type === "crashed") {
          finished = true;
          throw new code.AudioDecodeError({ code: "failed", message: `the decoding crashed (${message.message}); Sublime was reloaded` });
        } else {
          finished = true;
          throw new Error("this Sublime was closed");
        }
      }
    } finally {
      this.#streams.delete(id);
      if (!finished && this.#converter === converter) {
        // Left early: the worker stops and closes the reading.
        converter.post({ kind: "decodeStop", stream: id });
      }
      converter.hold(false);
    }
  }

  /** `sublime-media.js`, or that the module has no containers. */
  #code() {
    if (!this.#mediaCode) {
      throw new Error(NO_MEDIA);
    }
    return this.#mediaCode;
  }

  /** The module's media calls, each a message to the conversion worker. */
  #media() {
    const call = (kind, fields) => this.#call(kind, fields);
    return {
      asynchronous: true,
      planBegin: (length) => call("planBegin", { length }),
      planEnd: () => call("planEnd"),
      planFeed: (offset, bytes) => call("planFeed", { offset, bytes }),
      planInfo: () => call("planInfo"),
      planRun: (from, to, options) => call("planRun", { from, to, options }),
      planStream: (from, to, options, keep, least) => call("planStream", { from, to, options, keep, least }),
      muxOpen: (options) => call("muxOpen", { options }),
      muxTrack: (handle, options, description) => call("muxTrack", { handle, options, description }),
      muxChunks: async (handle, chunks) => {
        const answer = await call("muxChunks", { handle, chunks });
        const outputs = [];
        let at = 0;
        for (const length of answer.lengths) {
          outputs.push(answer.bytes.subarray(at, at + length));
          at += length;
        }
        return { code: answer.code, message: answer.message, outputs };
      },
      muxFinish: (handle) => call("muxFinish", { handle }),
      muxPadding: (handle, track, padding) => call("muxPadding", { handle, track, padding }),
      muxDescription: (handle, track, options, description) => call("muxDescription", { handle, track, options, description }),
      muxSubtitles: (handle, options) => call("muxSubtitles", { handle, options }),
      muxCues: (handle, track, bytes) => call("muxCues", { handle, track, bytes }),
      demuxText: (handle, track, bytes) => call("demuxText", { handle, track, bytes }),
      muxCover: (handle, bytes) => call("muxCover", { handle, bytes }),
      videoConfig: (codec, bytes) => call("videoConfig", { codec, bytes }),
      videoDescription: (codec, bytes) => call("videoDescription", { codec, bytes }),
      muxClose: (handle) => {
        call("muxClose", { handle }).catch(() => {});
      },
      demuxOpen: (length) => call("demuxOpen", { length }),
      // A view of a longer buffer would be sent with all of it.
      demuxFeed: (handle, offset, bytes) => call("demuxFeed", {
        handle, offset, bytes: bytes.byteLength === bytes.buffer.byteLength ? bytes : bytes.slice(),
      }),
      demuxAdvance: (handle) => call("demuxAdvance", { handle }),
      demuxVerify: (handle, track, level) => call("demuxVerify", { handle, track, level }),
      demuxIndex: (handle, track) => call("demuxIndex", { handle, track }),
      demuxRanges: (handle, track, first, count) => call("demuxRanges", { handle, track, first, count }),
      demuxScan: (handle, track, samples) => call("demuxScan", { handle, track, samples }),
      demuxFetch: (handle, track, first, count) => call("demuxFetch", { handle, track, first, count }),
      demuxFetchFrom: (handle, track, ticks, count) => call("demuxFetch", { handle, track, first: 0, count, ticks }),
      demuxCues: (handle, track) => call("demuxCues", { handle, track }),
      demuxClose: (handle) => call("demuxClose", { handle }),
    };
  }

  /**
   * Gives the module a font for the characters the standard PDF fonts
   * lack; `Sublime.addFont`, as a promise. Resolves to
   * `{ family, outlines, glyphs, bytes, face }`; rejects with why a font
   * was refused.
   */
  async addFont(bytes, { face = 0 } = {}) {
    let result;
    try {
      result = await this.#call("addFont", { bytes: bytesOf(bytes, "the font"), face });
    } catch (error) {
      if (error instanceof Crash) {
        throw new Error(`adding the font crashed (${error.message}); Sublime was reloaded and holds no fonts`);
      }
      throw error;
    }
    if (result.code !== 0) {
      throw new Error(`the font was not added: ${result.message}`);
    }
    return JSON.parse(result.message);
  }

  /** The fonts held, in the order they are searched. */
  async fonts() {
    return JSON.parse((await this.#call("fonts")).message);
  }

  /** Drops every font. */
  async clearFonts() {
    await this.#call("clearFonts");
  }

  /** Which characters of `text` (a string, or UTF-8 bytes) a PDF would show as `?` with the fonts held now. */
  async uncovered(text) {
    const bytes = typeof text === "string" ? new TextEncoder().encode(text) : text;
    return JSON.parse((await this.#call("uncovered", { bytes })).message);
  }

  /**
   * An image file's size as displayed and as stored, and its orientation;
   * `Sublime.probeImage`, as a promise (rejected with the reason when the
   * file cannot be read as `from`).
   */
  async probeImage(input, from) {
    const { code, message } = await this.#call("probeImage", { bytes: bytesOf(input, "the input"), from });
    if (code !== 0) {
      throw new Error(message);
    }
    return JSON.parse(message);
  }

  /** Every format: `[{id, name, extensions, category, read_options, write_options}]`. */
  async formats() {
    return JSON.parse((await this.#call("formats")).message);
  }

  /** Every conversion path: `[{from, to, fidelity}]`. */
  async paths() {
    return JSON.parse((await this.#call("paths")).message);
  }

  /** The format id for a file name, by extension, or null. */
  async formatFor(fileName) {
    const extension = fileName.toLowerCase().split(".").pop();
    for (const format of await this.formats()) {
      if (format.extensions.includes(extension)) {
        return format.id;
      }
    }
    return null;
  }

  /**
   * The bytes of the shared memory now: what the module has grown it to,
   * which only ever rises until a crash or `close()` drops it. 0 with the
   * fallback, whose memory is the worker's own.
   */
  get memoryBytes() {
    return this.#memory ? this.#memory.buffer.byteLength : 0;
  }

  /** The most pool workers busy at once since the workers started (0 without threads). */
  async peakThreads() {
    return (await this.#call("peak")).peak;
  }

  /**
   * For tests of a page's handling of `crashed`: makes the module trap, on
   * one of its threads (`"thread"`, threaded only) or in the conversion
   * worker (`"converter"`), and resolves to the crash's message once the
   * workers have been ended. The next call waits for the new ones.
   */
  async crash(where = "converter") {
    try {
      await this.#call("crash", { where });
    } catch (error) {
      if (error instanceof Crash) {
        return error.message;
      }
      throw error;
    }
    throw new Error("the module did not trap");
  }

  /**
   * For tests of the threaded module's allocator (`wasm/threads-stress.mjs`):
   * `threads` of its threads ask for cleared blocks and grow vectors,
   * `rounds` times each, while the memory grows. Resolves to
   * `{ crashed: false, set }` (`set`, the bytes found set in a cleared
   * block, is 0) or `{ crashed: true, message }` once the workers have been
   * ended after a trap. Best on a new instance, whose memory has yet to grow.
   * The full threaded module only: with a bundle (or the fallback) it rejects.
   */
  async stressMemory(threads, rounds) {
    try {
      const { set } = await this.#call("stressMemory", { threads, rounds });
      return { crashed: false, set };
    } catch (error) {
      if (error instanceof Crash) {
        return { crashed: true, message: error.message };
      }
      throw error;
    }
  }

  /** Ends every worker and drops the memory. Calls after it reject. */
  close() {
    this.#closed = true;
    this.#end();
    const pending = this.#pending;
    this.#pending = null;
    pending?.reject(new Error("this Sublime was closed"));
    this.#endStreams({ type: "closed" });
  }
}

/** The bytes of whatever holds them, as a view: nothing is copied. */
function bytesOf(data, what) {
  if (data instanceof Uint8Array) {
    return data;
  }
  if (ArrayBuffer.isView(data)) {
    return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
  }
  if (data instanceof ArrayBuffer || (typeof SharedArrayBuffer !== "undefined" && data instanceof SharedArrayBuffer)) {
    return new Uint8Array(data);
  }
  throw new TypeError(`${what} must be a typed array, a DataView, or an ArrayBuffer`);
}

/**
 * Samples in any of `encodeAudio`'s forms as the module takes them
 * (`Sublime.samplesOf`): `kind` 0 for 16-bit frames, 1 for float frames,
 * 2 for floats a channel after another.
 */
function samplesOf(pcm, spec) {
  const view = (array) => new Uint8Array(array.buffer, array.byteOffset, array.byteLength);
  let planes = null;
  let { sampleRate, channels, planar = false } = spec ?? {};
  if (pcm && typeof pcm.getChannelData === "function") {
    sampleRate ??= pcm.sampleRate;
    planes = Array.from({ length: pcm.numberOfChannels }, (_, channel) => pcm.getChannelData(channel));
  } else if (Array.isArray(pcm)) {
    planes = pcm;
  }
  if (planes) {
    if (planes.length === 0 || planes.some((plane) => !(plane instanceof Float32Array) || plane.length !== planes[0].length)) {
      throw new TypeError("the channels must be Float32Arrays of one length");
    }
    const joined = new Float32Array(planes.length * planes[0].length);
    planes.forEach((plane, channel) => joined.set(plane, channel * plane.length));
    return { bytes: view(joined), kind: 2, sampleRate, channels: planes.length };
  }
  if (pcm instanceof Float32Array) {
    return { bytes: view(pcm), kind: planar ? 2 : 1, sampleRate, channels: channels ?? 1 };
  }
  if (pcm instanceof Int16Array) {
    return { bytes: view(pcm), kind: 0, sampleRate, channels: channels ?? 1 };
  }
  throw new TypeError("the samples must be an AudioBuffer, Float32Arrays, a Float32Array or an Int16Array");
}

/** A trap in the module, as the calls see it. */
class Crash extends Error {}

/** How many threads convert at once: what was asked, or the machine's, capped. */
function threadCount(asked) {
  if (asked !== undefined) {
    const count = Math.floor(Number(asked));
    if (!(count >= 1)) {
      throw new Error(`threads must be a number from 1 to ${MOST_THREADS}`);
    }
    return Math.min(count, MOST_THREADS);
  }
  const machine = typeof navigator !== "undefined" && navigator.hardwareConcurrency ? navigator.hardwareConcurrency : 4;
  return Math.max(1, Math.min(machine, DEFAULT_MOST_THREADS));
}

/** The module's bytes from a URL, a Response, or bytes. */
async function read(source) {
  if (source instanceof Uint8Array || source instanceof ArrayBuffer) {
    return source;
  }
  const response = typeof Response !== "undefined" && source instanceof Response ? source : await fetch(source);
  if (!response.ok) {
    throw new Error(`could not load Sublime: ${response.status} ${response.statusText}`);
  }
  return response.arrayBuffer();
}

/** The file name a source was loaded from, or `otherwise` for bytes. */
function nameOf(source, otherwise) {
  const located = typeof source === "string" || source instanceof URL ? String(source)
    : typeof Response !== "undefined" && source instanceof Response ? source.url : "";
  const name = located.split(/[?#]/)[0].split("/").pop();
  return name || otherwise;
}

/**
 * The pages the module's imported memory starts at and may grow to, read
 * from its import section: a memory given to it must start at least as
 * large and stop no later.
 */
function memoryLimits(bytes) {
  let at = 8;
  const number = () => {
    let value = 0;
    let shift = 0;
    let byte;
    do {
      byte = bytes[at];
      at += 1;
      value += (byte & 0x7f) * 2 ** shift;
      shift += 7;
    } while (byte & 0x80);
    return value;
  };
  const limits = () => {
    const flags = number();
    const initial = number();
    return { initial, maximum: flags & 1 ? number() : 65536 };
  };
  while (at < bytes.length) {
    const section = bytes[at];
    at += 1;
    const size = number();
    const end = at + size;
    if (section === 2) {
      for (let left = number(); left > 0; left -= 1) {
        // Two names, the module's and the field's.
        const moduleName = number();
        at += moduleName;
        const fieldName = number();
        at += fieldName;
        const kind = bytes[at];
        at += 1;
        if (kind === 0) {
          number();
        } else if (kind === 1) {
          at += 1;
          limits();
        } else if (kind === 2) {
          return limits();
        } else {
          at += 2;
        }
      }
    }
    at = end;
  }
  throw new Error("this is not Sublime's threaded module: it imports no memory");
}

/** A shared memory the module accepts, as large a reservation as the engine grants. */
function sharedMemory(limits, maximumBytes) {
  let maximum = Math.min(limits.maximum, Math.max(limits.initial, Math.floor(maximumBytes / PAGE)));
  for (;;) {
    try {
      return new WebAssembly.Memory({ initial: limits.initial, maximum, shared: true });
    } catch (error) {
      // An address space too small for the reservation (a 32-bit browser, a phone).
      if (maximum <= limits.initial || maximum <= 4096) {
        throw error;
      }
      maximum = Math.max(limits.initial, Math.floor(maximum / 2));
    }
  }
}
