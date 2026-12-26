// Sublime in the browser: the JavaScript side of the module's contract.
// No bundler and no dependencies; an ES module that works in a page, a
// worker, or node.
//
//   import { Sublime } from "./sublime.js";
//   const sublime = await Sublime.load("./sublime.wasm");
//   const result = sublime.convert(bytes, "pages", "docx");
//   // result.status: "converted" | "converted-with-loss" | "failed" | "no-path" | "unknown-format"
//   // result.bytes: Uint8Array, result.message: string
//   // result.parts: files in the result; more than one means bytes is a ZIP of them
//   // result.losses: what this file lost, result.warnings: what else was odd
//   // result.uncovered: the characters a written PDF had no font for, or null
//
// Fonts for PDF. A written PDF is set in the standard Helvetica and
// Courier, which hold Western European text only. For any other script the
// command line searches the machine's fonts; a browser has none the module
// can read, so the page supplies them, at any time:
//
//   sublime.addFont(new Uint8Array(await (await fetch("NotoSans-Regular.ttf")).arrayBuffer()));
//   sublime.uncovered("Привет 日本語");  // which scripts still lack a font
//
// Without one, those characters are set as `?` and the result says so:
// `uncovered` (how many, which scripts, a sample) and a line in `losses`.
//
// Pixels already in hand (a canvas's ImageData) go straight to an image
// writer, with no file format between:
//
//   const img = ctx.getImageData(0, 0, w, h);
//   const out = sublime.encodeRGBA(img.width, img.height, img.data, "png", { effort: "fast" });
//
// Media containers convert like any file, streams copied and never
// re-encoded, with options to choose tracks, strip tags and cut:
//
//   sublime.convert(webm, "webm", "opus", { noVideo: true });
//   sublime.convert(mkv, "mkv", "webm", { noAudio: true, stripMetadata: true, start: "0:30", end: 75.5 });
//   sublime.convert(recording, "webm", "webm");  // a MediaRecorder file gets its index and length
//
// Copies. The input is written into the module's memory once and read
// there in place. The module keeps its output in its own memory until the
// next call, so `result.bytes` is a copy the caller owns (and can
// transfer); with `{ copy: false }` it is a view of that memory instead,
// valid until the next call on this instance.
//
// Video and audio files are large, and two things here never hold one.
// A stream copy (a change of container, the audio alone, a cut, a turn,
// tags removed: nothing re-encoded) is planned from the file's index and
// comes back as a Blob made of slices of the file:
//
//   const out = await sublime.remux(file, "mov", "mp4", { "strip-metadata": true });
//   // out.blob: the new file; out.losses, out.warnings as convert's
//
// And a push muxer takes the chunks of WebCodecs encoders as they are
// emitted and writes a real MP4, MOV, M4A, WebM or Matroska file a piece
// at a time:
//
//   const mux = sublime.createMuxer("webm", { video: true, audio: true, onData: (bytes, position) => ... });
//   new VideoEncoder({ output: (chunk, meta) => mux.addVideoChunk(chunk, meta), error });
//   new AudioEncoder({ output: (chunk, meta) => mux.addAudioChunk(chunk, meta), error });
//   ... mux.finish();
//
// Both are in `sublime-media.js`, which `load` imports for a module that
// has the video and audio containers (the full modules and the bundles
// with the media family): ship it beside this file with those. A bundle
// without media never asks for it, and says of `remux`, `probe` and
// `createMuxer` that they are not in this build. wasm/README.md has the
// whole of it.
//
// Audio is decoded to samples a chunk at a time, from a `File` that is
// never held: planar 32-bit floats at the file's own rate, nothing
// resampled (WAV, AIFF, FLAC, MP3, AAC; and AAC, ALAC, Vorbis, Opus,
// FLAC, MP3 and PCM in MP4, MOV, M4A, Matroska, WebM, Ogg and MPEG-TS):
//
//   for await (const { channels, sampleRate, frameOffset } of sublime.decodeAudio(file, { start: 30, end: 90 })) { ... }
//   const info = await sublime.probeAudio(file);  // { codec, sampleRate, channels, duration, ... }
//
// That is in `sublime-decode.js`, which `load` imports for a module with
// the audio family, and for one with the media family alone, whose AAC
// encoder (`createAudioEncoder`) is there too: ship it beside this file
// with those.
//
// Animations (GIF, APNG, WebP) are read and written a frame at a time, for
// a page that edits them:
//
//   for (const frame of sublime.openAnimation(gif)) { ... frame.data, frame.delay ... }
//   const encoder = sublime.createAnimationEncoder("gif", { width, height });
//   encoder.addFrame(rgba, { delay: 40 }); ... const { bytes } = encoder.finish();
//
// That is in `sublime-animation.js`, which `load` imports for a module with
// the animation family (the full modules and `sublime-images-animation`):
// ship it beside this file with those.
//
// A conversion that traps (the engine's stack or memory ran out) leaves the
// module's state broken, so the instance is dropped and a fresh one made
// from the compiled module; that call returns `status: "failed"` with
// `crashed: true`, and later calls work as before. The fresh instance holds
// no fonts: add them again (`fonts()` is empty until then).

/** Whether a compiled module has the media calls: the media family's containers. */
function hasMedia(module) {
  return WebAssembly.Module.exports(module).some((entry) => entry.name === "mux_open");
}

const NO_MEDIA = "video and audio containers are not in this build: remux, probe, openDemuxer and createMuxer come with the media family";

/** Whether a compiled module decodes audio: the audio family. */
function hasDecode(module) {
  return WebAssembly.Module.exports(module).some((entry) => entry.name === "decode_open");
}

const NO_DECODE = "audio is not decoded in this build: decodeAudio and probeAudio come with the audio family";

/** Whether a compiled module has the streaming AAC encoder: audio or media. */
function hasEncoder(module) {
  return WebAssembly.Module.exports(module).some((entry) => entry.name === "aac_open");
}

const NO_ENCODER = "there is no AAC encoder in this build: createAudioEncoder comes with the audio or the media family";

/** Whether a compiled module traces pictures: the svg family. */
function hasTrace(module) {
  return WebAssembly.Module.exports(module).some((entry) => entry.name === "trace_open");
}

const NO_TRACE = "pictures are not traced in this build: openTracer comes with the svg family";

/** Whether a compiled module reads and writes animations by frames: the animation family. */
function hasAnimation(module) {
  return WebAssembly.Module.exports(module).some((entry) => entry.name === "anim_open");
}

const NO_ANIMATION = "animations are not in this build: openAnimation and createAnimationEncoder come with the animation family";

/** Whether a compiled module draws PDF pages: the pdf-render family. */
function hasPages(module) {
  return WebAssembly.Module.exports(module).some((entry) => entry.name === "pdf_open");
}

const STATUS = ["converted", "failed", "converted-with-loss", "no-path", "unknown-format"];

export class Sublime {
  /** `source` is a URL, a Response, an ArrayBuffer, or a Uint8Array of `sublime.wasm`. */
  static async load(source) {
    let bytes;
    if (source instanceof Uint8Array || source instanceof ArrayBuffer) {
      bytes = source;
    } else {
      const response = source instanceof Response ? source : await fetch(source);
      if (!response.ok) {
        throw new Error(`could not load Sublime: ${response.status} ${response.statusText}`);
      }
      bytes = await response.arrayBuffer();
    }
    const host = { progress: null };
    const { module, instance } = await WebAssembly.instantiate(bytes, Sublime.imports(host));
    // Only a module with the containers needs the media code.
    const media = hasMedia(module) ? await import("./sublime-media.js") : null;
    const decoding = hasDecode(module) || hasEncoder(module) ? await import("./sublime-decode.js") : null;
    const tracing = hasTrace(module) ? await import("./sublime-trace.js") : null;
    const animating = hasAnimation(module) ? await import("./sublime-animation.js") : null;
    const pages = hasPages(module) ? await import("./sublime-pdf.js") : null;
    return new Sublime(instance, module, media, decoding, host, tracing, animating, pages);
  }

  /**
   * What the module imports: `sublime.progress(fraction)`, which a long
   * call (`convert`, `encodeAudio`) calls as it goes, once each whole
   * percent at most. `host.progress` is the callback of the call under
   * way (its `onProgress`), or null.
   */
  static imports(host) {
    return {
      sublime: {
        progress: (fraction) => {
          const told = host.progress;
          if (!told) {
            return;
          }
          try {
            told(fraction);
          } catch (error) {
            // Thrown into the module it would end the call as a crash:
            // held and thrown when the call returns.
            host.error ??= error;
          }
        },
      },
    };
  }

  /**
   * `module` (the compiled `WebAssembly.Module`) lets a trapped instance
   * be replaced. `media` is `sublime-media.js` as imported
   * (`await import("./sublime-media.js")`), for a module that has the
   * video and audio containers; `load` passes it. `decoding` is
   * `sublime-decode.js` likewise, for a module with the audio or the
   * media family, `tracing` is `sublime-trace.js` for one with the svg
   * family, `animating` `sublime-animation.js` for one with the
   * animation family, and `pages` `sublime-pdf.js` for one that draws PDF
   * pages.
   */
  constructor(
    instance, module, media = null, decoding = null, host = { progress: null }, tracing = null, animating = null, pages = null,
  ) {
    this.#pagesCode = pages;
    this.#host = host;
    this.exports = instance.exports;
    this.module = module;
    this.restarting = null;
    this.#mediaCode = media;
    this.#hasMedia = "mux_open" in instance.exports;
    this.#decodeCode = decoding;
    this.#hasDecode = "decode_open" in instance.exports;
    this.#hasEncoder = "aac_open" in instance.exports;
    this.#traceCode = tracing;
    this.#animationCode = animating;
    this.#hasAnimation = "anim_open" in instance.exports;
  }

  #traceCode = null;

  /**
   * Holds a picture to trace it into SVG, and trace it again as options
   * change, without reading it again: `input` is a file's bytes with
   * `from`, its format id ("png", "jpeg", ...), or an `ImageData` alone.
   * Resolves to a `Tracer` (`sublime-trace.js`):
   *
   *   const tracer = await sublime.openTracer(bytes, "png");
   *   const { status, svg } = await tracer.trace({ colors: 4, smoothing: 60 });
   *   tracer.close();
   *
   * `trace(options, { signal })` resolves with `status: "cancelled"` when
   * a later `trace` on the same tracer (or the signal) has made it stale,
   * so a slider can call it at every move. The options are `convert`'s
   * into "svg": `shapes` ("curves", or "pixels" for pixel art, which
   * takes none of the others), `colors` ("auto", 2 to 64, or "bw"), `threshold` (0 to
   * 255, "local" or "auto", with "bw"), `smoothing`, `corners` (0 to 100) and `despeckle`
   * (pixels). Rejects when the picture cannot be read. Comes with the
   * svg family.
   */
  async openTracer(input, from) {
    if (!hasTrace(this.module)) {
      throw new Error(NO_TRACE);
    }
    if (!this.#traceCode) {
      throw new Error("sublime-trace.js is not loaded: use Sublime.load, or pass it to the constructor");
    }
    if (!this.exports) {
      throw new Error("Sublime is reloading after a crash; await ready() and retry");
    }
    // The picture is in this instance's memory and in no other's.
    const own = this.exports;
    const backend = this.#traceCode.exportsTraceBackend(() => {
      if (this.exports !== own) {
        throw new Error("Sublime was reloaded after a crash; open the picture again");
      }
      return own;
    });
    const guarded = {};
    for (const [name, call] of Object.entries(backend)) {
      guarded[name] = (fields) => {
        try {
          return call(fields);
        } catch (error) {
          if (!(error instanceof WebAssembly.RuntimeError)) {
            throw error;
          }
          this.#restart();
          throw new Error(`the tracing crashed (${error.message}); Sublime was reloaded`);
        }
      };
    }
    return this.#traceCode.openTracer(guarded, input, from);
  }

  #animationCode = null;
  #hasAnimation = false;

  /** The module's animation calls on the instance there is now; a trap reloads the module, and what was open is gone. */
  #animationBackend() {
    if (!this.#hasAnimation) {
      throw new Error(NO_ANIMATION);
    }
    if (!this.#animationCode) {
      throw new Error("sublime-animation.js is not loaded: use Sublime.load, or pass it to the constructor");
    }
    const mine = this.exports;
    const backend = this.#animationCode.exportsAnimationBackend(() => {
      if (!mine || this.exports !== mine) {
        throw new Error("Sublime was reloaded after a crash; open the animation or the encoder again");
      }
      return mine;
    });
    for (const [name, call] of Object.entries(backend)) {
      if (typeof call !== "function") {
        continue;
      }
      backend[name] = (...args) => {
        if (name.endsWith("Close") && this.exports !== mine) {
          return undefined;
        }
        try {
          return call(...args);
        } catch (error) {
          if (!(error instanceof WebAssembly.RuntimeError)) {
            throw error;
          }
          this.#restart();
          throw new Error(`the animation crashed (${error.message}); Sublime was reloaded`);
        }
      };
    }
    return backend;
  }

  /**
   * Opens a GIF, an animated PNG or an animated WebP for its frames:
   * `bytes` is the file (a typed array, DataView or ArrayBuffer), its
   * format told by its content. Returns an `Animation`: `{ format, width,
   * height, plays, frameCount, delays, duration, broken, warnings }`, known
   * before any frame is decoded, and `nextFrame()`, which gives each frame
   * composed as a player shows it, or a `for` loop over it. Frames are
   * decoded one at a time and never held; the file's bytes are copied into
   * the module and held until `close()`. A still image of these formats is
   * an animation of one frame. A file cut short or damaged gives the whole
   * frames before the break (`broken` says why it stops). `maxPixels`
   * refuses a larger canvas before room is made for it. Throws an
   * `AnimationError` with a `code`. See `sublime-animation.js`.
   */
  openAnimation(bytes, options = {}) {
    const backend = this.#animationBackend();
    return this.#animationCode.openAnimation(backend, Sublime.#bytes(bytes, "the animation"), options);
  }

  /**
   * An encoder that takes whole RGBA frames one at a time and writes
   * `format`: "gif", "apng" or "webp" (lossless, or lossy
   * with a `quality` of 1 to 100). `options`: `width` and
   * `height`; `plays` (0, the default, is without end); `effort`; for GIF
   * `quality` (1 to 100, default 90) and `dither` ("diffusion", "ordered",
   * "none"), `colors` (2 to 256) and `lossy` (0 to 200), with
   * `observe(pixels)` for one palette over all frames; for GIF and APNG a
   * `palette` kept in its order; for APNG `alpha: false` when no frame has
   * transparency (a smaller file) and `frameCount` when it is known;
   * `mergeRepeats` to leave out frames the same as the one before (which is
   * shown for longer); and `onData(bytes,
   * position)` to be given the file as it is made. Returns an
   * `AnimationEncoder` with `addFrame(pixels, { delay })` and `finish()`.
   * The rectangle stored of each frame, its palette and its disposal are
   * the encoder's work. See `sublime-animation.js`.
   */
  createAnimationEncoder(format, options = {}) {
    const backend = this.#animationBackend();
    return this.#animationCode.createAnimationEncoder(backend, format, options);
  }

  #pagesCode = null;

  /**
   * Opens a PDF to draw its pages from, one after another or one again at
   * another size, without reading the file anew: `bytes` a Uint8Array or
   * ArrayBuffer, copied. Resolves to a `PdfDocument`: `pageCount`,
   * `pageSize(page)` in points, `render(page, { width, signal, ... })` to
   * RGBA pixels, `close()`. Fonts added with `addFont` set text whose own
   * font is not in the file and is not one of the standard ones. Rejects
   * for what is not a PDF, or asks for a password. wasm/README.md has the
   * whole of it ("PDF pages").
   */
  async openPdf(bytes) {
    if (!this.exports) {
      throw new Error("Sublime is reloading after a failed conversion; await ready() and retry");
    }
    if (!("pdf_open" in this.exports)) {
      throw new Error("PDF pages are not drawn in this build: openPdf comes with the pdf-render family");
    }
    if (!this.#pagesCode) {
      throw new Error("sublime-pdf.js is not loaded: use Sublime.load, or pass it to the constructor");
    }
    const backend = this.#pagesCode.exportsPdfBackend(() => this.exports, () => this.#restart());
    return this.#pagesCode.openPdf(backend, Sublime.#bytes(bytes, "the PDF"));
  }

  #decodeCode = null;
  #hasDecode = false;
  #hasEncoder = false;
  /** The callback of the call under way, for the module's progress import. */
  #host = { progress: null };

  /**
   * Runs `call` with `onProgress` (when it is a function) as the
   * callback the module's progress reaches; a callback that threw has
   * its error thrown once the call is over.
   */
  #reporting(onProgress, call) {
    this.#host.progress = typeof onProgress === "function" ? onProgress : null;
    this.#host.error = undefined;
    let result;
    try {
      result = call();
    } finally {
      this.#host.progress = null;
    }
    const thrown = this.#host.error;
    this.#host.error = undefined;
    if (thrown !== undefined) {
      throw thrown;
    }
    return result;
  }

  /** `sublime-decode.js`, or why `decodeAudio` and `probeAudio` are not to be had. */
  #decoding() {
    if (!this.#hasDecode) {
      throw new Error(NO_DECODE);
    }
    return this.#audioCode();
  }

  /** `sublime-decode.js` as loaded: the decoding and the encoder. */
  #audioCode() {
    if (!this.#decodeCode) {
      throw new Error("sublime-decode.js is not loaded: use Sublime.load, or pass it to the constructor");
    }
    return this.#decodeCode;
  }

  /** The module's decode calls, on whichever instance is current; a trap reloads the module. */
  #decodeBackend() {
    const code = this.#decoding();
    const backend = code.exportsDecodeBackend(() => {
      if (!this.exports) {
        throw new Error("Sublime was reloaded after a crash; decode the file again");
      }
      return this.exports;
    });
    const guarded = {};
    for (const [name, call] of Object.entries(backend)) {
      guarded[name] = (...args) => {
        try {
          return call(...args);
        } catch (error) {
          if (!(error instanceof WebAssembly.RuntimeError)) {
            throw error;
          }
          this.#restart();
          if (name === "decodeClose") {
            return undefined;
          }
          throw new code.AudioDecodeError({ code: "failed", message: `the decoding crashed (${error.message}); Sublime was reloaded` });
        }
      };
    }
    return guarded;
  }

  /**
   * Decodes an audio file to samples a chunk at a time without holding
   * it: `source` is a `Blob` (a `File`) or `{ size, read(offset, length) }`
   * as `remux` takes it. The module asks for the file a megabyte or so
   * at a time and lets each go once it is passed, so memory is a slice
   * of the file and a chunk of samples, however long the file is.
   *
   * WAV, AIFF and AIFF-C (8, 16, 24 and 32-bit integers, 32 and 64-bit
   * floats), FLAC, MP3 and AAC (ADTS); and the first audio track of an
   * MP4, MOV, M4A, 3GP, Matroska, WebM, Ogg or MPEG-TS file: AAC (LC, and
   * HE-AAC as its LC core at half the rate, with a warning), ALAC, Vorbis,
   * Opus (at 48 kHz), FLAC, MP3 or uncompressed, as each container holds
   * them. A codec without a decoder here (AC-3, E-AC-3, ...) is refused
   * by name: an `AudioDecodeError` with `code: "codec-unsupported"` and
   * `codec`. The other codes are `damaged`, `not-audio`, `range-invalid`
   * and `failed`.
   *
   * `options`: `start` and `end` in seconds of the audio (a sample-exact
   * span: the first chunk starts at `round(start * sampleRate)`; MP3's
   * encoder delay and padding, an MP4's edit list and Opus's pre-skip are
   * cut as `convert` cuts them), `chunkFrames`
   * (frames a chunk, 65,536 when not given; the last chunk may be
   * shorter), and `onChunk(chunk)`.
   *
   * Each chunk is `{ channels, buffer, sampleRate, frameOffset }`:
   * `channels` a `Float32Array` a channel (full scale at 1.0, not
   * clipped), at the file's own `sampleRate`, never resampled, every one
   * a view of the one `ArrayBuffer` that is `buffer` (to post a chunk
   * on, transfer `[chunk.buffer]`: the channels' buffers listed each
   * would name it twice, which throws); `frameOffset` the frame of
   * the audio its first sample is. With `onChunk`, resolves once every
   * chunk was handed to it (awaited when it returns a promise) to the
   * summary: what `probeAudio` says, with `read` (bytes of the file read),
   * `held` (the most of it the module held at once) and `warnings` (all
   * of them, those found while decoding too). Without, returns
   * an async iterator of the chunks, with `info` (a promise of what
   * `probeAudio` says, which settles as soon as the file's start is
   * read, whether or not the iterator was stepped) and `summary` (once
   * it is done); leaving the loop early (or `return()`) stops the
   * decoding, and one that is neither run to its end nor left stays
   * open. A `Blob` is read 4 MiB at a time once the reads follow one
   * another, the next block read while the module decodes.
   */
  decodeAudio(source, options = {}) {
    return this.#decoding().decodeAudio(this.#decodeBackend(), source, options);
  }

  /**
   * What an audio file is, without decoding it: `{ container, codec,
   * sampleRate, channels, bitDepth, frames, duration, estimated,
   * decodable, warnings }`. `bitDepth` is the source's bits a sample for
   * PCM, FLAC and ALAC, null for a lossy codec; `frames` (at
   * `sampleRate`) and `duration` (seconds) are both null or both set,
   * exact where the file counts frames, else from what the container
   * states; `estimated` marks both as worked out from the file's size
   * (an MP3 without a frame count, a FLAC without a length, an ADTS or
   * MPEG Layer II file); `decodable` says whether `decodeAudio` decodes
   * its codec; `warnings` (`{ code, message }`) what its setup says will
   * not be decoded as made (`he-aac-core-only`). wasm/README.md has
   * each field. Rejects with an `AudioDecodeError` (`not-audio`,
   * `damaged`).
   */
  async probeAudio(source, options = {}) {
    return this.#decoding().probeAudio(this.#decodeBackend(), source, options);
  }

  #mediaCode = null;
  #hasMedia = false;

  /** `sublime-media.js`, or why `remux`, `probe` and `createMuxer` are not to be had. */
  #code() {
    if (!this.#hasMedia) {
      throw new Error(NO_MEDIA);
    }
    if (!this.#mediaCode) {
      throw new Error("sublime-media.js is not loaded: use Sublime.load, or pass it to the constructor");
    }
    return this.#mediaCode;
  }

  /** Resolves once the module can convert again after a crash. */
  async ready() {
    await this.restarting;
  }

  /**
   * Converts `input` (Uint8Array) from one format id to another. `options`
   * takes the command line's flags without their dashes:
   * `{ quality: 60, effort: "fast", sheet: "Data", page: 2, delimiter: ";" }`,
   * and for images `{ width: 640, height: 480, fit: "cover" }`,
   * `{ scale: 0.5 }`, or for an icon `{ sizes: [16, 32, 48] }`; with any of
   * these an image converts to its own format too ("png" to "png").
   * One the conversion does not use comes back in `warnings`, with what
   * the converters warned of in this file. `losses` is what this file
   * actually lost (`message` has it too, after what the path may lose).
   * `uncovered` is null, or for a PDF written without a font for some of
   * its text `{ characters, scripts: [{ script, characters }], sample }`:
   * what `addFont` would fix. `error` is null, or for a copy between
   * video or audio containers that was refused (`status: "failed"`)
   * because the target cannot hold some of the file's streams
   * `{ code: "stream-unsupported", target, streams: [{ index, kind,
   * codec, holdableIn }] }`: every such stream, by its index in what
   * `probe` lists, and the containers that hold it. Leave the stream
   * out (`noVideo`, `noAudio`, `noSubtitles`), pass
   * `dropUnsupported: true` to drop each with a loss, or convert to one of `holdableIn`.
   *
   * `subtitles` puts subtitle files (SubRip, WebVTT, SubStation Alpha)
   * into a video ("mp4", "mov", "mkv", "webm"), a track each, as the
   * command line's `--subtitles` does:
   * `{ subtitles: [{ file: "film.en.srt", bytes, language, name, default, forced }] }`.
   * `file` is the file's name, whose extension says what it is and which
   * gives the language where `language` does not (`film.pt-BR.vtt`);
   * `bytes` a typed array, an ArrayBuffer or the file's text. `remux`
   * takes the same, and a `File` as `bytes`.
   *
   * `input` is a Uint8Array, any other typed array or DataView, or an
   * ArrayBuffer. It is copied into the module's memory once and read
   * there; the array passed in is not kept.
   *
   * `result.bytes` is a copy the caller owns. One option is not the
   * command line's: `copy: false` makes `result.bytes` a view of the
   * module's memory instead, saving that copy. The view is valid until the
   * next call on this instance, which frees or moves what it shows; use it
   * at once (`new Blob([result.bytes])`, a write, an upload) and do not
   * post it to another thread, which would clone the module's whole memory.
   */
  convert(input, from, to, options = {}) {
    const { onProgress, ...rest } = options;
    return this.#reporting(onProgress, () => this.#convert(input, from, to, rest));
  }

  #convert(input, from, to, options) {
    if (!this.exports) {
      return Sublime.#crashed("Sublime is reloading after a failed conversion; await ready() and retry");
    }
    const { copy = true, subtitles, ...flags } = options;
    const source = Sublime.#bytes(input, "the input");
    const fromBytes = new TextEncoder().encode(from);
    const toBytes = new TextEncoder().encode(to);
    const optionBytes = Sublime.#options(flags, this.#subtitles(subtitles));
    const fromPtr = this.#place(fromBytes);
    const toPtr = this.#place(toBytes);
    const inputPtr = this.#place(source);
    const optionsPtr = this.#place(optionBytes);
    let code;
    try {
      code = this.exports.convert_with(
        fromPtr, fromBytes.length, toPtr, toBytes.length, inputPtr, source.length, optionsPtr, optionBytes.length,
      );
    } catch (error) {
      // A trap: the instance's memory and stack are not to be trusted, so
      // nothing more is called on it (not even dealloc).
      this.#restart();
      return Sublime.#crashed(`the conversion crashed (${error.message}); Sublime was reloaded`);
    }
    this.exports.dealloc(optionsPtr, optionBytes.length);
    this.exports.dealloc(inputPtr, source.length);
    this.exports.dealloc(toPtr, toBytes.length);
    this.exports.dealloc(fromPtr, fromBytes.length);
    return this.#result(code, copy);
  }

  /**
   * Describes an image file without converting it: `{ format, width,
   * height, storedWidth, storedHeight, orientation, color }`. `width` and
   * `height` are the size as displayed: what `convert` writes, what a
   * resize's `width`, `height` and `fit` are measured against, and what a
   * browser's `<img>` shows. `storedWidth` and `storedHeight` are the
   * pixels as the file stores them; `orientation` is how they are turned
   * to be shown, as Exif numbers it (1 upright, 6 a quarter turn
   * clockwise, 8 anticlockwise, 2 to 5 and 7 mirrored), or null when the
   * file does not say. `color` is "gray", "gray+alpha", "rgb" or "rgba".
   * `input` is as `convert`'s, `from` an image format id ("png",
   * "jpeg", "webp", "heic", ...). Throws an Error with the reason when the
   * file cannot be read as `from`.
   */
  probeImage(input, from) {
    if (!this.exports) {
      throw new Error("Sublime is reloading after a failed conversion; await ready() and retry");
    }
    const source = Sublime.#bytes(input, "the input");
    const fromBytes = new TextEncoder().encode(from);
    const fromPtr = this.#place(fromBytes);
    const inputPtr = this.#place(source);
    let code;
    try {
      code = this.exports.probe_image(fromPtr, fromBytes.length, inputPtr, source.length);
    } catch (error) {
      this.#restart();
      throw new Error(`the probe crashed (${error.message}); Sublime was reloaded`);
    }
    this.exports.dealloc(inputPtr, source.length);
    this.exports.dealloc(fromPtr, fromBytes.length);
    const message = this.#message();
    if (code !== 0) {
      throw new Error(message);
    }
    return JSON.parse(message);
  }

  /**
   * Writes pixels already in hand as an image, with no file format in
   * between: `sublime.encodeRGBA(img.width, img.height, img.data, "png")`
   * for a canvas's `ImageData`. `to` is any image format that is written
   * ("png", "jpeg", "webp", "heic", "tiff", "bmp", "qoi", "pdf", ...);
   * `options` are `convert`'s (`{ quality: 85 }`, `{ effort: "fast" }`,
   * `copy: false`), and so is the result.
   *
   * The pixel format is `ImageData`'s: RGBA, four bytes a pixel, eight
   * bits a channel, alpha not premultiplied, rows from the top down with
   * no padding, so `pixels` is `width * height * 4` bytes (anything else
   * is `failed`). `pixels` is a Uint8ClampedArray, a Uint8Array, any other
   * typed array or DataView, or an ArrayBuffer; none is copied in
   * JavaScript. It is copied into the module's memory once, and each row
   * goes to the image writer from there: there is no second copy of the
   * image and nothing to parse. The array passed in is not kept.
   *
   * Pixels that are opaque throughout (every alpha 255, as a canvas
   * without transparency gives) are written without an alpha channel: the
   * same picture, smaller and sooner. JPEG and the other formats without
   * alpha flatten transparent pixels onto white.
   */
  encodeRGBA(width, height, pixels, to, options = {}) {
    return this.#encode(width, height, 4, pixels, to, options);
  }

  /** `encodeRGBA` for pixels without alpha: RGB, three bytes a pixel, `width * height * 3` bytes. */
  encodeRGB(width, height, pixels, to, options = {}) {
    return this.#encode(width, height, 3, pixels, to, options);
  }

  /**
   * Writes samples already in hand as an audio file, with no WAV made
   * first: `sublime.encodeAudio(audioBuffer, null, "mp3", { quality: 80 })`
   * for a decoded `AudioBuffer`. `to` is any audio format that is written
   * ("mp3", "m4a" and "aac" (AAC-LC in an M4A file or an ADTS stream),
   * "flac", "wav", "aiff"); `options` are `convert`'s (for MP3 and AAC
   * `{ quality }` from 1 to 100, 80 by default, or `{ bitrate: 192 }` for a
   * constant rate, and `{ effort }`), and so is the result.
   *
   * `pcm` is an `AudioBuffer` (its own rate and channels are used), or an
   * array of Float32Arrays, one a channel (`getChannelData`'s), or one
   * Float32Array or Int16Array of interleaved frames; for the last three
   * `spec` is `{ sampleRate, channels }`, and `{ planar: true }` says a
   * single Float32Array holds a channel after another. Floats have full
   * scale at 1. The samples are copied into the module's memory once.
   *
   * `options.onProgress(fraction)`, when given, is called as the encoder
   * takes the samples: 0 to 1, once each whole percent at most, the last
   * with 1 (`convert` takes it too: how much of its input was read). It
   * runs during the call, on this thread; an error it throws is thrown
   * when the call returns.
   */
  encodeAudio(pcm, spec, to, options = {}) {
    const { onProgress, ...rest } = options;
    return this.#reporting(onProgress, () => this.#encodeAudio(pcm, spec, to, rest));
  }

  #encodeAudio(pcm, spec, to, options) {
    if (!this.exports) {
      return Sublime.#crashed("Sublime is reloading after a failed conversion; await ready() and retry");
    }
    const { copy = true, ...flags } = options;
    const audio = Sublime.samplesOf(pcm, spec);
    const toBytes = new TextEncoder().encode(to);
    const optionBytes = Sublime.#options(flags);
    const toPtr = this.#place(toBytes);
    const samplesPtr = this.#place(audio.bytes);
    const optionsPtr = this.#place(optionBytes);
    let code;
    try {
      code = this.exports.encode_audio(
        audio.sampleRate, audio.channels, audio.kind, samplesPtr, audio.bytes.length,
        toPtr, toBytes.length, optionsPtr, optionBytes.length,
      );
    } catch (error) {
      this.#restart();
      return Sublime.#crashed(`the conversion crashed (${error.message}); Sublime was reloaded`);
    }
    this.exports.dealloc(optionsPtr, optionBytes.length);
    this.exports.dealloc(samplesPtr, audio.bytes.length);
    this.exports.dealloc(toPtr, toBytes.length);
    return this.#result(code, copy);
  }

  /**
   * Samples in any of `encodeAudio`'s forms as the module takes them:
   * `{ bytes, kind, sampleRate, channels }`, `kind` 0 for 16-bit frames,
   * 1 for float frames, 2 for floats a channel after another.
   */
  static samplesOf(pcm, spec) {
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

  #encode(width, height, channels, pixels, to, options) {
    if (!this.exports) {
      return Sublime.#crashed("Sublime is reloading after a failed conversion; await ready() and retry");
    }
    const { copy = true, ...flags } = options;
    const source = Sublime.#bytes(pixels, "the pixels");
    const toBytes = new TextEncoder().encode(to);
    const optionBytes = Sublime.#options(flags);
    const toPtr = this.#place(toBytes);
    const pixelsPtr = this.#place(source);
    const optionsPtr = this.#place(optionBytes);
    let code;
    try {
      code = this.exports.encode_pixels(
        width, height, channels, pixelsPtr, source.length, toPtr, toBytes.length, optionsPtr, optionBytes.length,
      );
    } catch (error) {
      this.#restart();
      return Sublime.#crashed(`the conversion crashed (${error.message}); Sublime was reloaded`);
    }
    this.exports.dealloc(optionsPtr, optionBytes.length);
    this.exports.dealloc(pixelsPtr, source.length);
    this.exports.dealloc(toPtr, toBytes.length);
    return this.#result(code, copy);
  }

  /**
   * Copies a media file from one container to another (or into its own)
   * without decoding it and without holding it: `source` is a `Blob` (a
   * `File` from an input or a drop), or `{ size, read(offset, length) }`
   * where `read` returns the bytes or a promise of them. Of an MP4, MOV,
   * M4A or 3GP file only the index is read (some kilobytes to a few
   * megabytes, wherever in the file it lies); the samples are never
   * brought into the module. A Matroska, WebM, Ogg, Opus or MPEG-TS file
   * has no index to plan from: it is read through once, four megabytes
   * at a time, and never held either (see the end of this comment).
   *
   * `from` and `to` are "mp4", "mov", "m4a" (and "3gp" to read). `options`
   * are `convert`'s for these formats: `{ "no-audio": true }` (mute),
   * `{ "no-video": true }` or `to: "m4a"` (the audio alone),
   * `{ "no-subtitles": true }`, `{ "audio-track": 2 }`, `{ "strip-metadata": true }`,
   * `{ rotate: 90 }`, `{ start: 12.5, end: "1:30" }` (a cut, from the key
   * frame before `start`), `{ layout: "end" }` (the index after the
   * media; the default puts it first, so the file plays while it
   * downloads), `{ subtitles: [{ bytes: srtFile, language: "en" }] }`
   * (subtitle files put in, as `convert` takes them; `bytes` may be a
   * `File` too). `layout: "fragmented"` is not planned: use `convert`.
   *
   * Resolves to `{ status, message, warnings, losses, crashed, pieces,
   * size, blob, writeTo }`, statuses as `convert`'s. `pieces` is the new
   * file in order: each a Uint8Array (written here: the index) or
   * `{ offset, length }` (a range of the source). For a `Blob` source,
   * `blob` is the new file made of those, which copies nothing: its
   * ranges are slices of the source, read only when the blob is
   * (downloaded, uploaded, or written to disk). Otherwise, or to stream
   * it somewhere, `await result.writeTo((bytes, position) => ...)` reads
   * the source a few megabytes at a time and hands each piece over.
   *
   * From "mkv", "webm", "ogg", "opus" and "ts" (into those, "flac", "mp4",
   * "mov" and "m4a", as far as `convert` goes, with its options, refusals
   * and bytes) the file is read through instead. With a `Blob` source,
   * `blob` is the new file, made as the source was read: frames of a
   * Matroska or WebM source of `options.sliceBytes` bytes and more (4096
   * when not given) are slices of the source, the rest bytes the module
   * made, a few megabytes a `Blob`; `ranges` and `rangeBytes` count the
   * slices, and `pieces` is empty. With `{ size, read }`, or
   * `options.blob: false`, the first pass only measures (`size`, the
   * status, `losses`; `blob` is null) and `writeTo` reads the source a
   * second time, writing the file in order as it is made. `read` and
   * `held` are the bytes of the source the first pass read and the most
   * of it the module held at once.
   */
  async remux(source, from, to, options = {}) {
    if (!this.exports) {
      return { ...Sublime.#crashed("Sublime is reloading after a failed conversion; await ready() and retry"), pieces: [], size: 0, blob: null };
    }
    if (!this.#hasMedia) {
      return {
        status: "unknown-format", bytes: new Uint8Array(0), message: NO_MEDIA, parts: 0, warnings: [], losses: [],
        uncovered: null, error: null, crashed: false, pieces: [], size: 0, blob: null,
      };
    }
    const { remux } = this.#code();
    // A copy read through a second time (`writeTo` without a `Blob`)
    // takes its turn like a first, and a crash in it reloads the module.
    const later = (work) => {
      const turn = this.#remuxing.then(async () => {
        try {
          return await work();
        } catch (error) {
          if (!(error instanceof WebAssembly.RuntimeError)) {
            throw error;
          }
          this.#restart();
          throw new Error(`the copy crashed (${error.message}); Sublime was reloaded`);
        }
      });
      this.#remuxing = turn.catch(() => {});
      return turn;
    };
    // One at a time: the module holds one file's index while it plans.
    const turn = this.#remuxing.then(async () => {
      try {
        return await remux(this.#media(), source, from, to, options, later);
      } catch (error) {
        if (!(error instanceof WebAssembly.RuntimeError)) {
          throw error;
        }
        this.#restart();
        return { ...Sublime.#crashed(`the copy crashed (${error.message}); Sublime was reloaded`), pieces: [], size: 0, blob: null };
      }
    });
    this.#remuxing = turn.catch(() => {});
    return turn;
  }

  #remuxing = Promise.resolve();

  /**
   * What a media file holds, read from its index alone (MP4, MOV, M4A,
   * 3GP) or from its start (Matroska, WebM, Ogg, FLAC, MPEG-TS, which
   * give no per-track `duration`, `samples` or `keyframes`): `source` as
   * `remux` takes it. Resolves to
   * `{ brand, fragmented, duration, tracks, tags, pictures }`: `duration`
   * in seconds; each track `{ id, kind ("video", "audio", "subtitle",
   * "other"), codec ("h264", "hevc", "av1", "vp9", "aac", "opus", ...),
   * duration, samples, keyframes, language, enabled }` with `width`,
   * `height`, `rotation` for video and `sampleRate`, `channels` for
   * audio; `tags` by name (`TITLE`, `ARTIST`, `LOCATION`, `MAKE`, ...);
   * `pictures` the count of cover images. Rejects when the file is not
   * one of these, or the module is a bundle without the media family.
   */
  async probe(source) {
    const { probe } = this.#code();
    const turn = this.#remuxing.then(() => probe(this.#media(), source));
    this.#remuxing = turn.catch(() => {});
    return turn;
  }

  /**
   * Opens a video or audio file for its packets, to decode with
   * WebCodecs, seek in and cut: MP4, MOV, M4A and 3GP, plain and
   * fragmented. Only the file's index is read (`source` is a `Blob`, a
   * `File`, or `{ size, read(offset, length) }`, as `remux` takes it; in
   * a worker a `Blob` is read with `FileReaderSync`). Resolves to a
   * `Demuxer` (`sublime-media.js`):
   *
   * - `container` (`"mp4"` or `"mov"`), `brand`, `fragmented`, `duration`
   *   (seconds), `timescale` and `durationTicks` (the movie's clock),
   *   `creationTime` (ISO 8601, or null), `indexAtFront`, `tags`,
   *   `pictures`, `warnings` (`{ code, message }`: `truncated` for a
   *   file cut short, whose index stops at the last whole sample);
   * - `tracks`: each with `id`, `kind`, `codec`, `codecString` (RFC
   *   6381, from the stream), `description` (WebCodecs' `description`,
   *   or null), `timescale`, `sampleCount`, `keyframeCount`, `bitrate`,
   *   `durationTicks`, `startUs`, `edits`, and what its picture or its
   *   sound is (`wasm/README.md` lists every field);
   * - `index(trackId, { flags })`: the track's whole sample index as
   *   typed arrays (`offset`, `size`, `dts`, `ptsOffset`, `duration`,
   *   `flags`, `keyframes`) with `count`, `timescale`, `startTicks`,
   *   `presentedTicks`, `reorderDepth` and `flagsFrom`;
   * - `read(trackId, first, count)`: packets in decode order, `{ sample,
   *   data }`, each `data` a buffer of its own, in the form WebCodecs
   *   takes with the track's `description`;
   * - `close()`.
   *
   * `options.onIndexProgress(read, total)` is called as the index is
   * gathered (a fragmented file's is spread over the file). A Matroska,
   * WebM or MPEG-TS file keeps no index: it is read through once for
   * one, before this resolves, or, with `options.index: "lazy"`, as far
   * as `read` asks and to its end when `index` is called; until then
   * `indexComplete` is false, the tracks' counts are null,
   * `keyTimes(trackId)` gives a Matroska file's Cues and
   * `readAt(trackId, ticks, count)` reads from one (`wasm/README.md`,
   * "Files without an index"). Rejects with a `DemuxError`: `code` is
   * `damaged`, `not-video` (not a file told apart here),
   * `container-unsupported` with `container` (Ogg and FLAC files are
   * not opened) or `failed`.
   */
  async openDemuxer(source, options = {}) {
    return this.#code().openDemuxer(this.#media(), source, options);
  }

  /**
   * A push muxer: give it encoded chunks as they are made and it writes
   * an MP4, MOV or M4A file, a piece at a time, holding only the file's
   * index (4 to 16 bytes a chunk), or a WebM or Matroska file, holding
   * one cluster and a short queue that puts the tracks' chunks in order.
   * Made for WebCodecs: a `VideoEncoder`'s and an `AudioEncoder`'s output
   * callbacks pass straight through.
   *
   *   const mux = sublime.createMuxer("mp4", {
   *     video: true, audio: true,
   *     onData: (bytes, position) => file.write(bytes, { at: position }),
   *   });
   *   const video = new VideoEncoder({ output: (chunk, meta) => mux.addVideoChunk(chunk, meta), error: console.error });
   *   const audio = new AudioEncoder({ output: (chunk, meta) => mux.addAudioChunk(chunk, meta), error: console.error });
   *   // ... encode ...
   *   await video.flush(); await audio.flush();
   *   const { size } = mux.finish();
   *
   * `format` is "mp4", "mov", "m4a", "webm" or "mkv". WebM holds VP8,
   * VP9, AV1, Opus, Vorbis and WebVTT, and a track of anything else is refused
   * when it is added; WebM and Matroska have one layout (leave `layout`
   * out) and take no `rotation`. `options`:
   *
   * - `video`, `audio`: `true` to say such a track is coming (the muxer
   *   then holds the first chunks until every track said to come has
   *   shown its `decoderConfig`, so name only what will come), or the
   *   decoder config itself, to add the track at once.
   * - `tracks`: decoder configs for any number of tracks, as `addTrack`
   *   takes them; `addChunk(number, chunk)` then names the track.
   * - `layout`: `"end"` (the default: media first, index last; one pass),
   *   `"faststart"` (the index before the media, so the file plays
   *   while it downloads: with `onData`, room is left for it at the
   *   start and it is written there at the end; without, the muxer
   *   holds the file and puts the index in at `finish` in exactly the
   *   bytes it takes),
   *   or `"fragmented"` (pieces with an index each: nothing is ever
   *   written back, a file cut short still plays, and it is what Media
   *   Source Extensions take). `faststart: true` and `fragmented: true`
   *   say the same.
   * - `reserve` (bytes) or `expectedDuration` (seconds): the room
   *   `faststart` leaves with `onData`; 4 MiB when neither is given
   *   (about three quarters of an hour of video at 30 frames a second
   *   with audio). An index that outgrows it is written at the end
   *   instead, with a warning from `finish`; what it does not fill
   *   stays in the file as padding. Without `onData` no room is left
   *   and neither option means anything.
   * - `fragmentDuration` (seconds, default 2): a fragmented file's piece.
   * - `tags`: `{ title: "...", artist: "..." }`.
   * - `chapters`: `[{ atUs, title }]`, microseconds from the start of the
   *   file: in MP4 and MOV a list (`chpl`) and the text track QuickTime
   *   reads, in Matroska and WebM their Chapters.
   * - `subtitles`: `[{ language, name, default, forced, codec, cues }]`, a
   *   subtitle track each, `cues` being `{ startUs, endUs, text }`: what
   *   `addSubtitleTrack` takes. Not in M4A.
   * - `cover`: `{ bytes }`, a JPEG or a PNG, in MP4, M4A and Matroska.
   * - `onData(bytes, position)`: called with each piece of the file and
   *   where it belongs. Positions go up, except at `finish`, which goes
   *   back to write the media's length (and with `faststart` the index)
   *   over the start; `fragmented` never goes back. It may return a
   *   promise: the next piece waits for it, a rejected one fails the
   *   muxer with its error, and the calls that write then return
   *   promises to `await` (`addChunk`, `finish` and the rest) on this
   *   loader too. Without `onData` the
   *   file is gathered in memory and `finish()` returns it.
   *
   * See `Muxer` in `sublime-media.js` for `addTrack`, `addChunk`,
   * `addDescription` and `copySamples` (a source's samples as they are,
   * which come to `onData` as `{ blob, start, end, position }`),
   * `addSubtitleTrack`, `addCues`, `addVideoChunk`, `addAudioChunk`, `finish` and `close`. Chunks are
   * written in the order they are given: interleave the tracks by time
   * (encoders running side by side do).
   */
  createMuxer(format, options = {}) {
    if (!this.exports) {
      throw new Error("Sublime is reloading after a failed conversion; await ready() and retry");
    }
    const { Muxer } = this.#code();
    return new Muxer(this.#media(), format, options);
  }

  /**
   * What a video decoder config says of its stream: its codec string and
   * `description` (`avcC`, `hvcC`, `av1C`; a demuxer track's or an
   * encoder's `decoderConfig`'s) as `{ codec, codecString, profile, level,
   * bitDepth, chromaBitDepth, chroma, width, height, pixelAspect, colour,
   * interlaced, refFrames, reorderFrames, entropy, pocType, spsId, ppsId,
   * lengthSize }`, null where the codec or the description does not say.
   * Throws for a description that cannot be read. `compatible` compares two.
   */
  parseVideoConfig(codec, description) {
    return this.#code().parseVideoConfig(this.#media(), codec, description);
  }

  /**
   * The `description` of the stream whose first key frame is `keyFrame`,
   * for an encoder that gives none: H.264 and HEVC in the Annex B form
   * with their parameter sets, or AV1. A Uint8Array.
   */
  videoDescription(codec, keyFrame) {
    return this.#code().videoDescription(this.#media(), codec, keyFrame);
  }

  /**
   * Whether two streams' pictures can follow one another in one track,
   * from what `parseVideoConfig` says of each: `{ same, differences,
   * notes }`, the differences in words. See `compatible` in
   * `sublime-media.js`.
   */
  compatible(first, second) {
    return this.#code().compatible(first, second);
  }

  /**
   * One description for two H.264 streams in one track: `source`'s
   * parameter sets and `encoder`'s beside them under free ids. Returns
   * `{ codec, description, ppsIds, lengthSize, encoderLengthSize }`; the
   * encoder's access units go through `bitstream.renumberPps(unit,
   * ppsIds)`. See `joinDescriptions` in `sublime-media.js`.
   */
  joinDescriptions(source, encoder) {
    return this.#code().joinDescriptions(source, encoder);
  }

  /**
   * Plain functions on H.264 and HEVC access units, none of which calls
   * the module: `annexBToLengthPrefixed`, `lengthPrefixedToAnnexB`,
   * `parameterSets`, `insertParameterSets`, `stripUnits` and `renumberPps`; see
   * `sublime-media.js`.
   */
  get bitstream() {
    const { annexBToLengthPrefixed, lengthPrefixedToAnnexB, parameterSets, insertParameterSets, stripUnits, renumberPps } = this.#code();
    return { annexBToLengthPrefixed, lengthPrefixedToAnnexB, parameterSets, insertParameterSets, stripUnits, renumberPps };
  }

  /**
   * The most bytes a fast-start MP4's index takes for a file of so many
   * samples: what to give `createMuxer`'s `reserve`. See
   * `estimateIndexBytes` in `sublime-media.js`.
   */
  estimateIndexBytes(options) {
    return this.#code().estimateIndexBytes(options);
  }

  /**
   * A streaming audio encoder, for samples that come a piece at a time
   * and packets that go to a muxer: `createAudioEncoder("aac", {
   * sampleRate, channels, quality, bitrate, effort })` (AAC-LC). Its
   * `config` is the `AudioDecoderConfig` (`description`: the
   * AudioSpecificConfig), `encoderDelay` and `frameSize` are 1024
   * samples; `encode(planes)` returns the whole packets made so far and
   * `finish()` the rest and the `padding`. Comes with the audio or
   * the media family (`sublime-decode.js`). See `AacEncoder` there.
   */
  createAudioEncoder(codec, options = {}) {
    if (!this.#hasEncoder) {
      throw new Error(NO_ENCODER);
    }
    const code = this.#audioCode();
    const backend = code.exportsEncodeBackend(() => {
      if (!this.exports) {
        throw new Error("Sublime was reloaded after a crash; start the encoder again");
      }
      return this.exports;
    });
    return code.createAudioEncoder(backend, codec, options);
  }

  /** The module's media calls, on whichever instance is current. */
  #media() {
    return this.#code().exportsBackend(() => {
      if (!this.exports) {
        throw new Error("Sublime was reloaded after a crash; start the muxer or the copy again");
      }
      return this.exports;
    });
  }

  /** The bytes of whatever holds them, as a view: nothing is copied. */
  static #bytes(data, what) {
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
   * Options as the module takes them: `key=value` lines. A name goes as
   * it was given: the module reads `noAudio` and `"no-audio"` as the
   * command line's `--no-audio`, here and at every other entry point
   * (`remux`, `createMuxer`, the encoders), so there is one place that
   * knows the names.
   */
  static #options(flags, more = "") {
    const lines = Object.entries(flags).map(([key, value]) => `${key}=${value}`);
    return new TextEncoder().encode([...lines, more].filter(Boolean).join("\n"));
  }

  /** `convert`'s `subtitles` as option lines. Without the containers no conversion uses it, and the module says so. */
  #subtitles(files) {
    if (this.#mediaCode) {
      return this.#mediaCode.subtitleLines(files);
    }
    return files?.length > 0 ? "subtitles=files" : "";
  }

  /** What a conversion left in the module, as `convert` returns it. */
  #result(code, copy) {
    const status = STATUS[code] ?? "failed";
    const bytes = status === "converted" || status === "converted-with-loss" ? this.#output(copy) : new Uint8Array(0);
    // More than one part: `bytes` is a ZIP holding a file per part.
    const parts = status === "converted" || status === "converted-with-loss" ? this.exports.output_parts() : 0;
    const warningText = new TextDecoder().decode(
      new Uint8Array(this.exports.memory.buffer, this.exports.warnings_ptr() >>> 0, this.exports.warnings_len() >>> 0),
    );
    const warnings = warningText ? warningText.split("\n") : [];
    const reportText = new TextDecoder().decode(
      new Uint8Array(this.exports.memory.buffer, this.exports.report_ptr() >>> 0, this.exports.report_len() >>> 0),
    );
    const { losses, uncovered, error = null } = reportText ? JSON.parse(reportText) : { losses: [], uncovered: null };
    return { status, bytes, message: this.#message(), parts, warnings, losses, uncovered, error, crashed: false };
  }

  static #crashed(message) {
    return {
      status: "failed", bytes: new Uint8Array(0), message, parts: 0, warnings: [], losses: [], uncovered: null, error: null, crashed: true,
    };
  }

  /**
   * Gives the module a font (Uint8Array of a `.ttf`, `.otf`, or `.ttc`
   * file) for the characters the standard PDF fonts lack. Call it whenever:
   * at load, or later when a document turns out to need it; every
   * conversion after it uses the font.
   *
   * Several fonts: a character is set in the first font added that has
   * it, so add the fonts for running text first and broad fallbacks (a
   * CJK font, symbols) last; to prefer Japanese shapes for Han characters,
   * add the Japanese font before a Chinese one.
   *
   * Accepted: TrueType outlines (`.ttf`, or `.otf` with `glyf`) and
   * CID-keyed CFF (`.otf`; every CJK font), alone or in a collection
   * (`.ttc`/`.otc`, `face` picks which, from 0). Refused here, with the
   * reason, rather than during a conversion: name-keyed CFF `.otf`, WOFF
   * and WOFF2, and anything damaged. Only the glyphs a document uses are
   * embedded in it.
   *
   * The bytes are copied into the module's memory once and held there
   * until `clearFonts()`; conversions share them. The array passed in is
   * not kept, so it can be dropped. The same file added twice is held once.
   *
   * Returns `{ family, outlines, glyphs, bytes, face }` (`outlines` is
   * "truetype" or "cff"); throws an Error saying why a font was refused.
   */
  addFont(bytes, { face = 0 } = {}) {
    if (!this.exports) {
      throw new Error("Sublime is reloading after a failed conversion; await ready() and retry");
    }
    bytes = Sublime.#bytes(bytes, "the font");
    // The module takes the buffer over, whether it keeps the font or not.
    const ptr = this.#place(bytes);
    let code;
    try {
      code = this.exports.add_font(ptr, bytes.length, face);
    } catch (error) {
      this.#restart();
      throw new Error(`adding the font crashed (${error.message}); Sublime was reloaded and holds no fonts`);
    }
    if (code !== 0) {
      throw new Error(`the font was not added: ${this.#message()}`);
    }
    return JSON.parse(this.#message());
  }

  /** The fonts held, in the order they are searched: `[{family, outlines, glyphs, bytes, face}]`. */
  fonts() {
    this.exports.fonts();
    return JSON.parse(this.#message());
  }

  /** Drops every font. (To remove one, clear and add the others again.)
   * Their memory is reused by later fonts and conversions; a WebAssembly
   * memory never shrinks, so the page's footprint does not fall. */
  clearFonts() {
    this.exports.clear_fonts();
  }

  /**
   * Which characters of `text` (a string, or UTF-8 bytes) a PDF would show
   * as `?` with the fonts held now: `{ characters, scripts: [{ script,
   * characters }], sample }`, most frequent script first; `characters` is
   * 0 when nothing is missing. Scripts are named by Unicode block
   * ("Cyrillic", "Greek", "Arabic", "Hebrew", "Han", "Kana", "Hangul",
   * "Devanagari", "Thai", "Symbols", "Emoji", ...). It reads text, so it
   * answers before converting for a text format's source; for any
   * document, a conversion's `result.uncovered` says the same afterwards.
   */
  uncovered(text) {
    const bytes = typeof text === "string" ? new TextEncoder().encode(text) : text;
    const ptr = this.#place(bytes);
    this.exports.uncovered(ptr, bytes.length);
    this.exports.dealloc(ptr, bytes.length);
    return JSON.parse(this.#message());
  }

  /** A fresh instance from the compiled module: at once where the engine
   * allows it, otherwise (a large module on a browser's main thread)
   * asynchronously, with `ready()` resolving when it is done. */
  #restart() {
    this.exports = null;
    if (!this.module) {
      return;
    }
    try {
      this.exports = new WebAssembly.Instance(this.module, Sublime.imports(this.#host)).exports;
    } catch {
      this.restarting = WebAssembly.instantiate(this.module, Sublime.imports(this.#host)).then((instance) => {
        this.exports = instance.exports;
        this.restarting = null;
      });
    }
  }

  /**
   * Every format: `[{id, name, extensions, category, read_options,
   * write_options}]`. Each option is `{ name, flag, type, description }`
   * with `min`/`max` (type "integer"), `min` it must be above (type
   * "number"), `values` (type "choice"), and
   * `default` where there is one; `name` is the key `convert` takes.
   */
  formats() {
    this.exports.formats();
    return JSON.parse(this.#message());
  }

  /** Every conversion path: `[{from, to, fidelity}]`. */
  paths() {
    this.exports.paths();
    return JSON.parse(this.#message());
  }

  /** The format id for a file name, by extension, or null. */
  formatFor(fileName) {
    const extension = fileName.toLowerCase().split(".").pop();
    for (const format of this.formats()) {
      if (format.extensions.includes(extension)) {
        return format.id;
      }
    }
    return null;
  }

  #place(bytes) {
    // Addresses are unsigned; past 2 GiB the i32 the export returns is not.
    const ptr = this.exports.alloc(bytes.length) >>> 0;
    new Uint8Array(this.exports.memory.buffer, ptr, bytes.length).set(bytes);
    return ptr;
  }

  #output(copy) {
    const ptr = this.exports.output_ptr() >>> 0;
    const len = this.exports.output_len() >>> 0;
    const view = new Uint8Array(this.exports.memory.buffer, ptr, len);
    return copy ? view.slice() : view;
  }

  #message() {
    const ptr = this.exports.message_ptr() >>> 0;
    const len = this.exports.message_len() >>> 0;
    return new TextDecoder().decode(new Uint8Array(this.exports.memory.buffer, ptr, len));
  }
}
