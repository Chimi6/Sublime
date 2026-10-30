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
//
// The module keeps its output in its own memory until the next call, so
// `result.bytes` is a copy the caller owns.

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
    const { instance } = await WebAssembly.instantiate(bytes, {});
    return new Sublime(instance);
  }

  constructor(instance) {
    this.exports = instance.exports;
  }

  /**
   * Converts `input` (Uint8Array) from one format id to another. `options`
   * takes the command line's flags without their dashes:
   * `{ quality: 60, effort: "fast", sheet: "Data", page: 2, delimiter: ";", width: 1200 }`.
   * One the conversion does not use comes back in `warnings`.
   */
  convert(input, from, to, options = {}) {
    const fromBytes = new TextEncoder().encode(from);
    const toBytes = new TextEncoder().encode(to);
    const optionBytes = new TextEncoder().encode(
      Object.entries(options).map(([key, value]) => `${key}=${value}`).join("\n"),
    );
    const fromPtr = this.#place(fromBytes);
    const toPtr = this.#place(toBytes);
    const inputPtr = this.#place(input);
    const optionsPtr = this.#place(optionBytes);
    let code;
    try {
      code = this.exports.convert_with(
        fromPtr, fromBytes.length, toPtr, toBytes.length, inputPtr, input.length, optionsPtr, optionBytes.length,
      );
    } finally {
      this.exports.dealloc(optionsPtr, optionBytes.length);
      this.exports.dealloc(inputPtr, input.length);
      this.exports.dealloc(toPtr, toBytes.length);
      this.exports.dealloc(fromPtr, fromBytes.length);
    }
    const status = STATUS[code] ?? "failed";
    const bytes = status === "converted" || status === "converted-with-loss" ? this.#output() : new Uint8Array(0);
    // More than one part: `bytes` is a ZIP holding a file per part.
    const parts = status === "converted" || status === "converted-with-loss" ? this.exports.output_parts() : 0;
    const warningText = new TextDecoder().decode(
      new Uint8Array(this.exports.memory.buffer, this.exports.warnings_ptr(), this.exports.warnings_len()),
    );
    const warnings = warningText ? warningText.split("\n") : [];
    return { status, bytes, message: this.#message(), parts, warnings };
  }

  /** Every format: `[{id, name, extensions, category}]`. */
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
    const ptr = this.exports.alloc(bytes.length);
    new Uint8Array(this.exports.memory.buffer, ptr, bytes.length).set(bytes);
    return ptr;
  }

  #output() {
    const ptr = this.exports.output_ptr();
    const len = this.exports.output_len();
    return new Uint8Array(this.exports.memory.buffer, ptr, len).slice();
  }

  #message() {
    const ptr = this.exports.message_ptr();
    const len = this.exports.message_len();
    return new TextDecoder().decode(new Uint8Array(this.exports.memory.buffer, ptr, len));
  }
}
