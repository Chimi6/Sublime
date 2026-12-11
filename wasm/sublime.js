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
//   sublime.convert(webm, "webm", "opus", { track: "audio" });
//   sublime.convert(mkv, "mkv", "webm", { noAudio: true, stripMetadata: true, start: "0:30", end: 75.5 });
//   sublime.convert(recording, "webm", "webm");  // a MediaRecorder file gets its index and length
//
// WebCodecs output goes into WebM (or Matroska) as it is encoded, in
// constant memory; see `createMuxer` and `Muxer` below.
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
// emitted and writes a real MP4, MOV or M4A a piece at a time:
//
//   const mux = sublime.createMuxer("mp4", { video: true, audio: true, onData: (bytes, position) => ... });
//   new VideoEncoder({ output: (chunk, meta) => mux.addVideoChunk(chunk, meta), error });
//   new AudioEncoder({ output: (chunk, meta) => mux.addAudioChunk(chunk, meta), error });
//   ... mux.finish();
//
// Both are in `sublime-media.js`, which this file imports; wasm/README.md
// has the whole of it.
//
// A conversion that traps (the engine's stack or memory ran out) leaves the
// module's state broken, so the instance is dropped and a fresh one made
// from the compiled module; that call returns `status: "failed"` with
// `crashed: true`, and later calls work as before. The fresh instance holds
// no fonts: add them again (`fonts()` is empty until then).

import { Muxer, exportsBackend, probe, remux } from "./sublime-media.js";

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
    const { module, instance } = await WebAssembly.instantiate(bytes, {});
    return new Sublime(instance, module);
  }

  /** `module` (the compiled `WebAssembly.Module`) lets a trapped instance be replaced. */
  constructor(instance, module) {
    this.exports = instance.exports;
    this.module = module;
    this.restarting = null;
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
   * what `addFont` would fix.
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
    if (!this.exports) {
      return Sublime.#crashed("Sublime is reloading after a failed conversion; await ready() and retry");
    }
    const { copy = true, ...flags } = options;
    const source = Sublime.#bytes(input, "the input");
    const fromBytes = new TextEncoder().encode(from);
    const toBytes = new TextEncoder().encode(to);
    const optionBytes = Sublime.#options(flags);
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
   * where `read` returns the bytes or a promise of them. Only the file's
   * index is read (some kilobytes to a few megabytes, wherever in the
   * file it lies); the samples are never brought into the module.
   *
   * `from` and `to` are "mp4", "mov", "m4a" (and "3gp" to read). `options`
   * are `convert`'s for these formats: `{ "no-audio": true }` (mute),
   * `{ "no-video": true }` or `to: "m4a"` (the audio alone),
   * `{ "audio-track": 2 }`, `{ "strip-metadata": true }`,
   * `{ rotate: 90 }`, `{ start: 12.5, end: "1:30" }` (a cut, from the key
   * frame before `start`), `{ layout: "end" }` (the index after the
   * media; the default puts it first, so the file plays while it
   * downloads). `layout: "fragmented"` is not planned: use `convert`.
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
   */
  async remux(source, from, to, options = {}) {
    if (!this.exports) {
      return { ...Sublime.#crashed("Sublime is reloading after a failed conversion; await ready() and retry"), pieces: [], size: 0, blob: null };
    }
    // One at a time: the module holds one file's index while it plans.
    const turn = this.#remuxing.then(async () => {
      try {
        return await remux(this.#media(), source, from, to, options);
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
   * What a media file (MP4, MOV, M4A, 3GP) holds, read from its index
   * alone: `source` as `remux` takes it. Resolves to
   * `{ brand, fragmented, duration, tracks, tags, pictures }`: `duration`
   * in seconds; each track `{ id, kind ("video", "audio", "subtitle",
   * "other"), codec ("h264", "hevc", "av1", "vp9", "aac", "opus", ...),
   * duration, samples, keyframes, language, enabled }` with `width`,
   * `height`, `rotation` for video and `sampleRate`, `channels` for
   * audio; `tags` by name (`TITLE`, `ARTIST`, `LOCATION`, `MAKE`, ...);
   * `pictures` the count of cover images. Rejects when the file is not
   * one of these.
   */
  async probe(source) {
    const turn = this.#remuxing.then(() => probe(this.#media(), source));
    this.#remuxing = turn.catch(() => {});
    return turn;
  }

  /**
   * A push muxer: give it encoded chunks as they are made and it writes
   * an MP4, MOV or M4A file, a piece at a time, holding only the file's
   * index (4 to 16 bytes a chunk). Made for WebCodecs: a `VideoEncoder`'s
   * and an `AudioEncoder`'s output callbacks pass straight through.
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
   * `format` is "mp4", "mov" or "m4a". `options`:
   *
   * - `video`, `audio`: `true` to say such a track is coming (the muxer
   *   then holds the first chunks until every track said to come has
   *   shown its `decoderConfig`, so name only what will come), or the
   *   decoder config itself, to add the track at once.
   * - `tracks`: decoder configs for any number of tracks, as `addTrack`
   *   takes them; `addChunk(number, chunk)` then names the track.
   * - `layout`: `"end"` (the default: media first, index last; one pass),
   *   `"faststart"` (room is left for the index at the start and it is
   *   written there at the end, so the file plays while it downloads),
   *   or `"fragmented"` (pieces with an index each: nothing is ever
   *   written back, a file cut short still plays, and it is what Media
   *   Source Extensions take). `faststart: true` and `fragmented: true`
   *   say the same.
   * - `reserve` (bytes) or `expectedDuration` (seconds): the room
   *   `faststart` leaves; 4 MiB when neither is given (about three
   *   quarters of an hour of video at 30 frames a second with audio).
   *   An index that outgrows it is written at the end instead, with a
   *   warning from `finish`.
   * - `fragmentDuration` (seconds, default 2): a fragmented file's piece.
   * - `tags`: `{ title: "...", artist: "..." }`.
   * - `onData(bytes, position)`: called with each piece of the file and
   *   where it belongs. Positions go up, except at `finish`, which goes
   *   back to write the media's length (and with `faststart` the index)
   *   over the start; `fragmented` never goes back. Without `onData` the
   *   file is gathered in memory and `finish()` returns it.
   *
   * See `Muxer` in `sublime-media.js` for `addTrack`, `addChunk`,
   * `addVideoChunk`, `addAudioChunk`, `finish` and `close`. Chunks are
   * written in the order they are given: interleave the tracks by time
   * (encoders running side by side do).
   */
  createMuxer(format, options = {}) {
    if (!this.exports) {
      throw new Error("Sublime is reloading after a failed conversion; await ready() and retry");
    }
    // WebM and Matroska still have their own muxer, with its own
    // options, until the two are one.
    if (format === "webm" || format === "mkv") {
      return this.#createMatroskaMuxer(format, options);
    }
    return new Muxer(this.#media(), format, options);
  }

  /** The module's media calls, on whichever instance is current. */
  #media() {
    return exportsBackend(() => {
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

  /** Options as the module takes them: `key=value` lines. */
  static #options(flags) {
    // `noAudio` is the command line's `--no-audio`.
    const name = (key) => key.replace(/[A-Z]/g, (letter) => `-${letter.toLowerCase()}`);
    return new TextEncoder().encode(
      Object.entries(flags).map(([key, value]) => `${name(key)}=${value}`).join("\n"),
    );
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
    const { losses, uncovered } = reportText ? JSON.parse(reportText) : { losses: [], uncovered: null };
    return { status, bytes, message: this.#message(), parts, warnings, losses, uncovered, crashed: false };
  }

  static #crashed(message) {
    return {
      status: "failed", bytes: new Uint8Array(0), message, parts: 0, warnings: [], losses: [], uncovered: null, crashed: true,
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
      this.exports = new WebAssembly.Instance(this.module, {}).exports;
    } catch {
      this.restarting = WebAssembly.instantiate(this.module, {}).then((instance) => {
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

  /**
   * A muxer to push encoded chunks into: WebCodecs output into `"webm"` (VP8, VP9, AV1, Opus, Vorbis) or
   * `"mkv"` (those and H.264, HEVC, AAC, FLAC, MP3), written as the chunks arrive. See `Muxer`.
   *
   *   const muxer = sublime.createMuxer("webm", {
   *     tracks: [{ codec: "vp09.00.10.08", codedWidth: 1280, codedHeight: 720 }, { codec: "opus", sampleRate: 48000, numberOfChannels: 2 }],
   *     onData: (bytes, position) => writable.write({ type: "write", position, data: bytes }),
   *   });
   *   new VideoEncoder({ output: (chunk, metadata) => muxer.addChunk(0, chunk, metadata), error });
   *   new AudioEncoder({ output: (chunk, metadata) => muxer.addChunk(1, chunk, metadata), error });
   *   const { patches } = muxer.finish();
   *   for (const { position, data } of patches) await writable.write({ type: "write", position, data });
   */
  #createMatroskaMuxer(format, options = {}) {
    const text = (value) => new TextEncoder().encode(value);
    const written = (extra) => ({
      message: this.#message(),
      bytes: this.#output(true),
      position: this.exports.output_position(),
      ...extra,
    });
    return new MatroskaMuxer({
      open: (lines) => {
        const formatBytes = text(format);
        const trackBytes = text(lines);
        const formatPointer = this.#place(formatBytes);
        const tracksPointer = this.#place(trackBytes);
        const id = this.exports.muxer_open(formatPointer, formatBytes.length, tracksPointer, trackBytes.length);
        this.exports.dealloc(tracksPointer, trackBytes.length);
        this.exports.dealloc(formatPointer, formatBytes.length);
        return written({ id });
      },
      add: (id, track, key, timestamp, duration, data) => {
        const pointer = this.#place(data);
        const code = this.exports.muxer_add(id, track, key ? 1 : 0, timestamp, duration, pointer, data.length);
        this.exports.dealloc(pointer, data.length);
        return written({ code });
      },
      finish: (id) => written({ code: this.exports.muxer_finish(id) }),
      drop: (id) => this.exports.muxer_drop(id),
    }, options);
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

/** `next(value)`, now or when `value` settles: one body for the module in this thread and the one in a worker. */
const after = (value, next) => (value instanceof Promise ? value.then(next) : next(value));

const hex = (bytes) => Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
const unhex = (text) => Uint8Array.from(text.match(/../g) ?? [], (pair) => parseInt(pair, 16));

/** The bytes of a BufferSource, or null. */
function bytesOrNull(data) {
  if (!data) {
    return null;
  }
  if (ArrayBuffer.isView(data)) {
    return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
  }
  return new Uint8Array(data);
}

/** Chunks wait for every track's first chunk (and its decoder configuration) no longer than this many bytes. */
const MOST_WAITING_BYTES = 32 << 20;

/**
 * A WebM or Matroska file being written from encoded chunks. Made by `createMuxer(format, { tracks, onData })`.
 *
 * - `tracks`: one WebCodecs decoder configuration a track, in the order `addChunk` numbers them:
 *   `{ codec, codedWidth, codedHeight, description? }` for video (`VideoDecoderConfig`),
 *   `{ codec, sampleRate, numberOfChannels, description? }` for audio (`AudioDecoderConfig`). `description` goes
 *   into the file as the codec's configuration (`av1C`, `avcC`, `hvcC`, `OpusHead`, the Vorbis headers, `fLaC`
 *   and its stream description, an AudioSpecificConfig). An encoder states it with its first chunk
 *   (`metadata.decoderConfig`): pass the metadata to `addChunk` and it is taken from there, so `tracks` need
 *   only say what is known up front.
 * - `onData(bytes, position)`: called with each piece of the file as it is written, in order (`position` is
 *   where it starts). Without it the pieces are kept and `finish()` returns the whole file.
 *
 * `addChunk(track, chunk, metadata)` takes an `EncodedVideoChunk` or `EncodedAudioChunk` (or `{ type, timestamp,
 * duration, data }` with times in microseconds). Nothing is written until every track has had its first chunk,
 * since that is when its configuration is known; from then on memory is one cluster (a few megabytes) and a
 * short queue that puts the tracks' chunks in order of time. `finish()` returns `{ size, patches, bytes }`:
 * `patches` (`[{ position, data }]`) are three fields at the start of the file known only now (its size, where
 * its seek index is, its duration); write them where the output can be rewound, or leave them, and the file
 * still plays. With the module in a worker (`SublimeThreads`) every method returns a promise.
 */
export class MatroskaMuxer {
  #backend;
  #tracks;
  #onData;
  #id = 0;
  /** The header has been asked for: chunks go to the module from here on. */
  #opened = false;
  /** The last call into the module, when it answers later (a worker): the next waits for it. */
  #tail = undefined;
  #waiting = [];
  #waitingBytes = 0;
  #pieces = [];
  #finished = false;

  constructor(backend, { tracks = [], onData = null } = {}) {
    if (!tracks.length) {
      throw new TypeError("a muxer needs tracks: one decoder configuration each");
    }
    this.#backend = backend;
    this.#onData = onData;
    this.#tracks = tracks.map((track) => ({
      codec: track.codec ?? "",
      width: track.codedWidth ?? track.width ?? 0,
      height: track.codedHeight ?? track.height ?? 0,
      sampleRate: track.sampleRate ?? 0,
      channels: track.numberOfChannels ?? 0,
      description: bytesOrNull(track.description),
      seen: false,
    }));
  }

  /** The index of the first video track, for `addChunk`. */
  get video() {
    return this.#tracks.findIndex((track) => track.width > 0 || /^(vp|av0|avc|hvc|hev)/.test(track.codec));
  }

  /** The index of the first audio track, for `addChunk`. */
  get audio() {
    return this.#tracks.findIndex((track) => track.sampleRate > 0);
  }

  #emit(written) {
    if (written.bytes.length === 0) {
      return;
    }
    if (this.#onData) {
      this.#onData(written.bytes, written.position);
    } else {
      this.#pieces.push(written.bytes);
    }
  }

  /** Runs `step` after every step before it. */
  #run(step) {
    const result = after(this.#tail, step);
    this.#tail = result instanceof Promise ? result.catch(() => {}) : undefined;
    return result;
  }

  #open() {
    // An AV1 encoder gives no description: the module makes the track's
    // from the sequence header that starts its first key chunk.
    const first = (index, track) => {
      if (track.description?.length || !/^av0?1/.test(track.codec)) {
        return "";
      }
      const chunk = this.#waiting.find((waiting) => waiting.track === index && waiting.key);
      return chunk ? hex(chunk.data.subarray(0, 1024)) : "";
    };
    const lines = this.#tracks.map((track, index) => [
      track.codec, track.width, track.height, track.sampleRate, track.channels, hex(track.description ?? []),
      first(index, track),
    ].join("\t")).join("\n");
    return after(this.#backend.open(lines), (opened) => {
      if (!opened.id) {
        throw new Error(`the muxer could not start: ${opened.message}`);
      }
      this.#id = opened.id;
      this.#emit(opened);
      const waiting = this.#waiting;
      this.#waiting = [];
      this.#waitingBytes = 0;
      let last;
      for (const chunk of waiting) {
        last = after(last, () => this.#add(chunk));
      }
      return last;
    });
  }

  #add({ track, key, timestamp, duration, data }) {
    return after(this.#backend.add(this.#id, track, key, timestamp, duration, data), (added) => {
      if (added.code !== 0) {
        throw new Error(`the chunk was not written: ${added.message}`);
      }
      this.#emit(added);
    });
  }

  /** Adds one encoded chunk to track `track` (its index in `tracks`). */
  addChunk(track, chunk, metadata = undefined) {
    const described = this.#tracks[track];
    if (!described || this.#finished) {
      throw new Error(this.#finished ? "the muxer is finished" : `the muxer has no track ${track}`);
    }
    let data;
    if (typeof chunk.copyTo === "function") {
      data = new Uint8Array(chunk.byteLength);
      chunk.copyTo(data);
    } else {
      data = bytesOrNull(chunk.data);
      if (!data) {
        throw new TypeError("a chunk is an EncodedVideoChunk, an EncodedAudioChunk, or { type, timestamp, duration, data }");
      }
    }
    const entry = {
      track,
      key: chunk.type !== "delta",
      timestamp: chunk.timestamp,
      duration: chunk.duration ?? -1,
      data,
    };
    if (this.#opened) {
      return this.#run(() => this.#add(entry));
    }
    // The file's header waits for what the encoders say of their streams.
    const config = metadata?.decoderConfig;
    if (config) {
      described.codec = config.codec ?? described.codec;
      described.width = config.codedWidth ?? described.width;
      described.height = config.codedHeight ?? described.height;
      described.sampleRate = config.sampleRate ?? described.sampleRate;
      described.channels = config.numberOfChannels ?? described.channels;
      described.description = bytesOrNull(config.description)?.slice() ?? described.description;
    }
    described.seen = true;
    this.#waiting.push(entry);
    this.#waitingBytes += data.length;
    if (this.#tracks.every((each) => each.seen) || this.#waitingBytes > MOST_WAITING_BYTES) {
      this.#opened = true;
      return this.#run(() => this.#open());
    }
    return undefined;
  }

  /** `addChunk` on the first video track. */
  addVideoChunk(chunk, metadata) {
    return this.addChunk(this.video, chunk, metadata);
  }

  /** `addChunk` on the first audio track. */
  addAudioChunk(chunk, metadata) {
    return this.addChunk(this.audio, chunk, metadata);
  }

  /** Ends the file: `{ size, patches: [{ position, data }], bytes }` (`bytes` is the whole file, patched, without `onData`; else null). */
  finish() {
    if (this.#finished) {
      throw new Error("the muxer is finished");
    }
    let opening;
    if (!this.#opened) {
      this.#opened = true;
      opening = this.#run(() => this.#open());
    }
    this.#finished = true;
    return after(opening, () => {
      return after(this.#run(() => this.#backend.finish(this.#id)), (ended) => {
        if (ended.code !== 0) {
          throw new Error(`the file was not finished: ${ended.message}`);
        }
        this.#emit(ended);
        const { size, patches: listed } = JSON.parse(ended.message);
        const patches = listed.map(({ position, data }) => ({ position, data: unhex(data) }));
        if (this.#onData) {
          return { size, patches, bytes: null };
        }
        const bytes = new Uint8Array(size);
        let at = 0;
        for (const piece of this.#pieces) {
          bytes.set(piece, at);
          at += piece.length;
        }
        this.#pieces = [];
        for (const { position, data } of patches) {
          bytes.set(data, position);
        }
        return { size, patches: [], bytes };
      });
    });
  }

  /** Abandons the file. */
  close() {
    this.#finished = true;
    this.#pieces = [];
    this.#waiting = [];
    return this.#run(() => (this.#id ? this.#backend.drop(this.#id) : undefined));
  }
}
