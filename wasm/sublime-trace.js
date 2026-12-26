// A picture traced into SVG again and again as its options change: what
// `openTracer` returns. The loaders import this for a module with the svg
// family; a page does not import it itself. wasm/README.md, "Tracing a
// picture into SVG", has the whole of it.

/** The module's trace calls, on the exports `current` returns. */
export function exportsTraceBackend(current) {
  const text = (exports, pointer, length) => new TextDecoder().decode(
    new Uint8Array(exports.memory.buffer, pointer >>> 0, length >>> 0).slice(),
  );
  const message = (exports) => text(exports, exports.message_ptr(), exports.message_len());
  const place = (exports, bytes) => {
    const pointer = exports.alloc(bytes.length) >>> 0;
    new Uint8Array(exports.memory.buffer, pointer, bytes.length).set(bytes);
    return pointer;
  };
  return {
    traceOpen: ({ bytes, from }) => {
      const exports = current();
      const name = new TextEncoder().encode(from);
      const namePointer = place(exports, name);
      const pointer = place(exports, bytes);
      const handle = exports.trace_open(namePointer, name.length, pointer, bytes.length);
      exports.dealloc(pointer, bytes.length);
      exports.dealloc(namePointer, name.length);
      return {
        handle,
        message: message(exports),
        warnings: text(exports, exports.warnings_ptr(), exports.warnings_len()),
        report: text(exports, exports.report_ptr(), exports.report_len()),
      };
    },
    traceOpenPixels: ({ bytes, width, height, channels }) => {
      const exports = current();
      const pointer = place(exports, bytes);
      const handle = exports.trace_open_pixels(width, height, channels, pointer, bytes.length);
      exports.dealloc(pointer, bytes.length);
      return { handle, message: message(exports), warnings: "", report: "" };
    },
    traceBegin: ({ handle, options }) => {
      const exports = current();
      const bytes = new TextEncoder().encode(options);
      const pointer = place(exports, bytes);
      const code = exports.trace_begin(handle, pointer, bytes.length);
      exports.dealloc(pointer, bytes.length);
      return { code, message: message(exports) };
    },
    traceStep: ({ handle }) => {
      const exports = current();
      const code = exports.trace_step(handle);
      if (code === MORE) {
        return { code };
      }
      return {
        code,
        message: message(exports),
        warnings: text(exports, exports.warnings_ptr(), exports.warnings_len()),
        bytes: new Uint8Array(exports.memory.buffer, exports.output_ptr() >>> 0, exports.output_len() >>> 0).slice(),
      };
    },
    traceClose: ({ handle }) => {
      current().trace_close(handle);
      return {};
    },
  };
}

/** What `trace_step` answers while a run has more to do. */
const MORE = 5;

const LOSS = "the picture is traced: its flat areas become shapes in a few colours, and what lies between colours is not kept";

/** Milliseconds a run keeps the thread before it lets other work in. */
const SLICE = 8;

/** Lets the page's events in: a macrotask, sooner than a timer's. */
const breathe = () => new Promise((resolve) => {
  if (typeof setImmediate === "function") {
    setImmediate(resolve);
    return;
  }
  const { port1, port2 } = new MessageChannel();
  port1.onmessage = () => {
    port1.close();
    resolve();
  };
  port2.postMessage(null);
});

const lines = (text) => (text ? text.split("\n") : []);

const viewOf = (data) => {
  if (ArrayBuffer.isView(data)) {
    return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
  }
  if (data instanceof ArrayBuffer) {
    return new Uint8Array(data);
  }
  throw new TypeError("the picture must be a typed array, a DataView, an ArrayBuffer, or an ImageData");
};

/**
 * Opens `input` on `backend`: a file's bytes with `from`, its format, or
 * an `ImageData` (`{ width, height, data }`).
 */
export async function openTracer(backend, input, from) {
  const isPixels = input && typeof input === "object" && "data" in input && "width" in input && "height" in input;
  const opened = isPixels
    ? await backend.traceOpenPixels({ bytes: viewOf(input.data), width: input.width, height: input.height, channels: 4 })
    : await backend.traceOpen({ bytes: viewOf(input), from: String(from) });
  if (opened.handle < 0) {
    throw new Error(opened.message);
  }
  return new Tracer(backend, opened);
}

/** A picture held for tracing. */
export class Tracer {
  #backend;
  #handle;
  #warnings;
  #losses;
  /** The run under way, if any: a later one takes its place. */
  #run = null;

  constructor(backend, { handle, warnings, report }) {
    this.#backend = backend;
    this.#handle = handle;
    this.#warnings = lines(warnings);
    this.#losses = report ? JSON.parse(report).losses : [];
  }

  /**
   * Traces the picture with `options` (`shapes`, `colors`, `threshold`,
   * `smoothing`, `corners`, `despeckle`: the command line's flags) and
   * resolves to `{ status, svg, bytes, message, width, height, colors,
   * nodes, warnings, losses }`, and `pixel_size` with `shapes: "pixels"`
   * (how many of the picture's pixels a square is wide). `status` is "converted-with-loss" (a
   * tracing always is), "failed" with the reason in `message` (an option
   * it does not take), or "cancelled": a later `trace` was called on this
   * tracer, `close` was, or `signal` (an `AbortSignal`) was aborted. So
   * a slider may call this at every move and use what is not cancelled.
   *
   * The work goes in steps of some milliseconds and lets the page's
   * events in between them. What an earlier run found is used again: with
   * only `smoothing` or `corners` changed the colours and edges are not
   * looked for again.
   */
  async trace(options = {}, { signal } = {}) {
    if (this.#handle < 0) {
      throw new Error("this tracer is closed");
    }
    const run = {};
    this.#run = run;
    const isStale = () => this.#run !== run || Boolean(signal?.aborted);
    const text = Object.entries(options)
      .filter(([, value]) => value !== undefined && value !== null)
      .map(([key, value]) => `${key}=${value}`)
      .join("\n");
    if (isStale()) {
      return ended("cancelled", "");
    }
    const begun = await this.#backend.traceBegin({ handle: this.#handle, options: text });
    if (begun.code !== 0) {
      return ended("failed", begun.message);
    }
    let since = performance.now();
    for (;;) {
      if (isStale()) {
        return ended("cancelled", "");
      }
      const step = await this.#backend.traceStep({ handle: this.#handle });
      if (step.code === MORE) {
        // On a worker each step is a message, which lets events in itself.
        if (!this.#backend.asynchronous && performance.now() - since > SLICE) {
          await breathe();
          since = performance.now();
        }
        continue;
      }
      if (isStale()) {
        return ended("cancelled", "");
      }
      if (step.code === 1) {
        return ended("failed", step.message);
      }
      const facts = JSON.parse(step.message);
      return {
        status: "converted-with-loss",
        svg: new TextDecoder().decode(step.bytes),
        bytes: step.bytes,
        message: LOSS,
        ...facts,
        warnings: [...this.#warnings, ...lines(step.warnings)],
        losses: this.#losses,
      };
    }
  }

  /** Lets go of the picture; a run under way is cancelled. */
  close() {
    if (this.#handle < 0) {
      return;
    }
    const handle = this.#handle;
    this.#handle = -1;
    this.#run = null;
    Promise.resolve()
      .then(() => this.#backend.traceClose({ handle }))
      .catch(() => {});
  }
}

const ended = (status, message) => ({
  status, svg: "", bytes: new Uint8Array(0), message, width: 0, height: 0, colors: [], nodes: 0, warnings: [], losses: [],
});
