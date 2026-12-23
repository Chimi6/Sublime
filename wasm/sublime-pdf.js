// PDF pages for a viewer: a file is opened once and its pages drawn as
// they are asked for, at any size, without reading the file again.
// `sublime.js` and `sublime-threads.js` import this for a module that
// draws pages (the full modules and the bundles with `pdf-render`); ship
// it beside them. wasm/README.md, "PDF pages", describes the calls.
//
// A page is drawn in steps of about a quarter of a million pixels. Between
// two of them other work runs and `options.signal` is looked at, so a
// drawing nobody waits for any more is dropped within a step.

export const NO_PDF = "PDF pages are not drawn in this build: openPdf comes with the pdf-render family";

/** How long steps may follow one another before the page gets a turn. */
const TURN_MS = 12;

/** Lets waiting events run: a message to oneself, which no timer delays. */
const breathe = typeof setImmediate === "function"
  ? () => new Promise((resolve) => setImmediate(resolve))
  : () => new Promise((resolve) => {
    const { port1, port2 } = new MessageChannel();
    port1.onmessage = () => {
      port1.close();
      resolve();
    };
    port2.postMessage(null);
  });

function aborted(signal) {
  if (signal?.aborted) {
    throw signal.reason ?? new DOMException("the drawing was abandoned", "AbortError");
  }
}

/** An open PDF. Made by `openPdf`. */
export class PdfDocument {
  #backend;
  #handle;
  #pages;

  constructor(backend, handle, pages) {
    this.#backend = backend;
    this.#handle = handle;
    this.#pages = pages;
  }

  /** How many pages it has. */
  get pageCount() {
    return this.#pages.length;
  }

  /** A page's `{ width, height }` in points (1/72 inch), cropped and turned as it is shown. Pages count from 1. */
  pageSize(page) {
    const size = this.#pages[page - 1];
    if (!size) {
      throw new RangeError(`the PDF has ${this.#pages.length} pages; there is no page ${page}`);
    }
    return { width: size[0], height: size[1] };
  }

  /**
   * Draws a page: `{ page, width, height, data, losses }`, `data` a
   * Uint8ClampedArray of RGBA that is the caller's own (for `new
   * ImageData(data, width, height)`), `losses` what was not drawn as the
   * file has it. `options`: `width` or `height` in pixels (the other keeps
   * the shape; both, and `fit`, as `convert`'s), or `scale`, a factor on
   * points (2: 144 dots an inch, two pixels a point), or `dpi`; 150 dots
   * an inch without any. `signal`, an AbortSignal, abandons it: the
   * promise rejects with the signal's reason.
   */
  async render(page, options = {}) {
    const { signal, scale, ...size } = options;
    this.pageSize(page);
    aborted(signal);
    if (this.#handle === null) {
      throw new Error("the PDF was closed");
    }
    if (scale !== undefined) {
      if (size.width ?? size.height ?? size.dpi) {
        throw new Error("give scale, or dpi, or width and height: not two of them");
      }
      size.dpi = 72 * scale;
    }
    for (const [name, value] of Object.entries(size)) {
      if (value === undefined) {
        delete size[name];
      }
    }
    const text = Object.entries(size).map(([name, value]) => `${name}=${value}`).join("\n");
    const backend = this.#backend;
    const drawing = await backend.pdfDraw(this.#handle, page, text);
    let done = null;
    try {
      let since = Date.now();
      for (;;) {
        aborted(signal);
        done = await backend.pdfStep(drawing.handle);
        if (done) {
          break;
        }
        if (backend.blocks && Date.now() - since >= TURN_MS) {
          await breathe();
          since = Date.now();
        }
      }
    } finally {
      if (!done) {
        await backend.pdfStop(drawing.handle);
      }
    }
    aborted(signal);
    return {
      page,
      width: drawing.width,
      height: drawing.height,
      data: new Uint8ClampedArray(done.bytes.buffer, done.bytes.byteOffset, done.bytes.length),
      losses: done.losses,
    };
  }

  /** Lets the file go; drawings under way finish. */
  async close() {
    if (this.#handle !== null) {
      const handle = this.#handle;
      this.#handle = null;
      await this.#backend.pdfClose(handle);
    }
  }
}

export async function openPdf(backend, bytes) {
  const { handle, pages } = await backend.pdfOpen(bytes);
  return new PdfDocument(backend, handle, pages);
}

/** The module's calls on whichever instance `current` gives; a trap goes to `crashed`. */
export function exportsPdfBackend(current, crashed) {
  const message = (exports) => new TextDecoder().decode(
    new Uint8Array(exports.memory.buffer, exports.message_ptr() >>> 0, exports.message_len() >>> 0),
  );
  const place = (exports, bytes) => {
    const pointer = exports.alloc(bytes.length) >>> 0;
    new Uint8Array(exports.memory.buffer, pointer, bytes.length).set(bytes);
    return pointer;
  };
  // Handles are of the instance that gave them: after a crash they name
  // nothing.
  let own = null;
  const run = (call) => {
    const exports = current();
    own ??= exports;
    if (own !== exports) {
      throw new Error("Sublime was reloaded after a crash; open the PDF again");
    }
    try {
      return call(exports);
    } catch (error) {
      if (!(error instanceof WebAssembly.RuntimeError)) {
        throw error;
      }
      crashed();
      throw new Error(`the drawing crashed (${error.message}); Sublime was reloaded`);
    }
  };
  return {
    // Its steps run where the caller does.
    blocks: true,
    pdfOpen: (bytes) => run((exports) => {
      const handle = exports.pdf_open(place(exports, bytes), bytes.length);
      if (handle < 0) {
        throw new Error(message(exports));
      }
      return { handle, pages: JSON.parse(message(exports)).pages };
    }),
    pdfDraw: (handle, page, options) => run((exports) => {
      const text = new TextEncoder().encode(options);
      const pointer = place(exports, text);
      const drawing = exports.pdf_draw(handle, page, pointer, text.length);
      exports.dealloc(pointer, text.length);
      if (drawing < 0) {
        throw new Error(message(exports));
      }
      return { handle: drawing, ...JSON.parse(message(exports)) };
    }),
    pdfStep: (drawing) => run((exports) => {
      const code = exports.pdf_step(drawing);
      if (code === 1) {
        throw new Error(message(exports));
      }
      if (code === 2) {
        return null;
      }
      const start = exports.output_ptr() >>> 0;
      return {
        bytes: new Uint8Array(exports.memory.buffer, start, exports.output_len() >>> 0).slice(),
        losses: JSON.parse(message(exports)).losses,
      };
    }),
    pdfStop: (drawing) => {
      if (current() === own) {
        run((exports) => exports.pdf_stop(drawing));
      }
    },
    pdfClose: (handle) => {
      if (current() === own) {
        run((exports) => exports.pdf_close(handle));
      }
    },
  };
}
