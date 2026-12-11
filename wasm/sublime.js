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
// Copies. The input is written into the module's memory once and read
// there in place. The module keeps its output in its own memory until the
// next call, so `result.bytes` is a copy the caller owns (and can
// transfer); with `{ copy: false }` it is a view of that memory instead,
// valid until the next call on this instance.
//
// A conversion that traps (the engine's stack or memory ran out) leaves the
// module's state broken, so the instance is dropped and a fresh one made
// from the compiled module; that call returns `status: "failed"` with
// `crashed: true`, and later calls work as before. The fresh instance holds
// no fonts: add them again (`fonts()` is empty until then).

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

  /**
   * Writes samples already in hand as an audio file, with no WAV made
   * first: `sublime.encodeAudio(audioBuffer, null, "mp3", { quality: 80 })`
   * for a decoded `AudioBuffer`. `to` is any audio format that is written
   * ("mp3", "flac", "wav", "aiff"); `options` are `convert`'s (for MP3
   * `{ quality }` from 1 to 100, 80 by default, or `{ bitrate: 192 }` for a
   * constant rate, and `{ effort }`), and so is the result.
   *
   * `pcm` is an `AudioBuffer` (its own rate and channels are used), or an
   * array of Float32Arrays, one a channel (`getChannelData`'s), or one
   * Float32Array or Int16Array of interleaved frames; for the last three
   * `spec` is `{ sampleRate, channels }`, and `{ planar: true }` says a
   * single Float32Array holds a channel after another. Floats have full
   * scale at 1. The samples are copied into the module's memory once.
   */
  encodeAudio(pcm, spec, to, options = {}) {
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
    return new TextEncoder().encode(
      Object.entries(flags).map(([key, value]) => `${key}=${value}`).join("\n"),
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
