// Animations a frame at a time (GIF, APNG, animated WebP), for a page that
// edits them: `sublime.openAnimation` reads frames and
// `sublime.createAnimationEncoder` writes them, on both loaders. The
// loaders import this file for a module with the animation family;
// wasm/README.md, "Animations a frame at a time", has the whole of it.

/** Runs `next` on `value`: at once, or when the promise it is settles. */
function then(value, next) {
  return value instanceof Promise ? value.then(next) : next(value);
}

/** What browsers show a frame for: one of 10 ms or less is shown for 100. */
export function shownDelay(delay) {
  return delay <= 10 ? 100 : delay;
}

/**
 * Why an animation is not to be read, or not further. `code`:
 * "not-animation" (no GIF, PNG or WebP file), "too-large" (more pixels than
 * `maxPixels`), "truncated" (the file ends before it should), "damaged", or
 * "failed" (the animation was closed, or the module reloaded).
 */
export class AnimationError extends Error {
  constructor({ code, message }) {
    super(message);
    this.name = "AnimationError";
    this.code = code;
  }
}

/** Takes calls in order: at once on the plain loader, one after another on the threaded one. */
class Turns {
  #asynchronous;
  #last = Promise.resolve();

  constructor(asynchronous) {
    this.#asynchronous = asynchronous;
  }

  run(work) {
    if (!this.#asynchronous) {
      return work();
    }
    const result = this.#last.then(work, work);
    this.#last = result.catch(() => {});
    return result;
  }
}

/**
 * An open animation; made by `sublime.openAnimation(bytes)`. The module
 * holds the file's bytes and one canvas, never the other frames.
 */
export class Animation {
  #backend;
  #handle;
  #turns;
  #index = 0;
  #closed = false;
  #ended = false;

  constructor(backend, handle, info) {
    this.#backend = backend;
    this.#handle = handle;
    this.#turns = new Turns(backend.asynchronous);
    /** "gif", "apng", "webp", or "png" for a PNG without frames. */
    this.format = info.format;
    /** The canvas, in pixels: every frame is this size. */
    this.width = info.width;
    this.height = info.height;
    /** How many times it plays; 0 is without end. */
    this.plays = info.plays;
    /** Each frame's delay in milliseconds, as the file states it. */
    this.delays = info.delays.map(([numerator, denominator]) => (numerator * 1000) / denominator);
    this.frameCount = this.delays.length;
    /** The sum of the delays, in milliseconds. */
    this.duration = this.delays.reduce((total, delay) => total + delay, 0);
    /**
     * Null, or where the file breaks and why: `{ code, message, frame }`,
     * `code` "truncated" or "damaged", `frame` the index of the first frame
     * that is not to be had. Known from the start for a file cut short;
     * damage inside a frame's image data is found when the frames before it
     * have been read.
     */
    this.broken = info.broken && { ...info.broken, frame: this.frameCount };
    /**
     * What was wrong and read past, `[{ code, message }]`: "no-trailer" (the
     * file has no end mark: it may be cut at a frame's end), "trailing-data",
     * and, once the frame is read, "short-image".
     */
    this.warnings = info.warnings;
  }

  /**
   * The next frame, or null after the last: `{ index, width, height, data,
   * delay, shownDelay, delayFraction, changed }`. `data` is the whole canvas
   * as a player shows it, RGBA with alpha not premultiplied
   * (`new ImageData(frame.data, frame.width)`), the caller's to keep.
   * `delay` is what the file states, in milliseconds, and `shownDelay` what
   * browsers show it for; `delayFraction` is `[numerator, denominator]` in
   * seconds, exact. `changed` (`{ x, y, width, height }`) is the part that
   * may differ from the frame before. A promise on the threaded loader.
   *
   * At a break in the file (`broken`) it is null too, not an error: every
   * frame before it was whole.
   */
  nextFrame() {
    return this.#turns.run(() => {
      if (this.#closed) {
        throw new AnimationError({ code: "failed", message: "the animation is closed" });
      }
      if (this.#ended) {
        return null;
      }
      return then(this.#backend.animNext(this.#handle), ({ code, message, bytes }) => {
        if (code === 3) {
          throw new AnimationError(JSON.parse(message));
        }
        if (code !== 1) {
          this.#ended = true;
          if (code === 2) {
            this.broken = { ...JSON.parse(message), frame: this.#index };
          }
          return null;
        }
        const { delay: [numerator, denominator], changed: [x, y, width, height], warnings } = JSON.parse(message);
        for (const warning of warnings) {
          if (!this.warnings.some((known) => known.code === warning.code)) this.warnings.push(warning);
        }
        const delay = (numerator * 1000) / denominator;
        const index = this.#index;
        this.#index += 1;
        return {
          index,
          width: this.width,
          height: this.height,
          data: new Uint8ClampedArray(bytes.buffer, bytes.byteOffset, bytes.byteLength),
          delay,
          shownDelay: shownDelay(delay),
          delayFraction: [numerator, denominator],
          changed: { x, y, width, height },
        };
      });
    });
  }

  /** Starts again from the first frame. (There is no going back one: a frame is drawn over those before it.) */
  rewind() {
    return this.#turns.run(() => {
      if (this.#closed) {
        throw new AnimationError({ code: "failed", message: "the animation is closed" });
      }
      return then(this.#backend.animRewind(this.#handle), ({ code, message }) => {
        if (code !== 0) {
          throw new AnimationError(JSON.parse(message));
        }
        this.#index = 0;
        this.#ended = false;
      });
    });
  }

  /** Lets go of the file. Done by itself only when a loop over the frames ends. */
  close() {
    if (!this.#closed) {
      this.#closed = true;
      this.#backend.animClose(this.#handle);
    }
  }

  /** `for (const frame of animation)`, on the plain loader; closes the animation when the loop ends. */
  *[Symbol.iterator]() {
    if (this.#backend.asynchronous) {
      throw new Error("frames come as promises here: use `for await`");
    }
    try {
      for (let frame = this.nextFrame(); frame; frame = this.nextFrame()) {
        yield frame;
      }
    } finally {
      this.close();
    }
  }

  /** `for await (const frame of animation)`, on either loader; closes the animation when the loop ends. */
  async *[Symbol.asyncIterator]() {
    try {
      for (let frame = await this.nextFrame(); frame; frame = await this.nextFrame()) {
        yield frame;
      }
    } finally {
      this.close();
    }
  }
}

/** Opens an animation; see `Sublime.openAnimation`. */
export function openAnimation(backend, bytes, { maxPixels = 0 } = {}) {
  if (!(maxPixels >= 0)) {
    throw new TypeError("maxPixels is a number of pixels");
  }
  return then(backend.animOpen(bytes, maxPixels), ({ handle, message }) => {
    if (handle < 0) {
      throw new AnimationError(JSON.parse(message));
    }
    return new Animation(backend, handle, JSON.parse(message));
  });
}

/** A delay as whole numbers: `[numerator, denominator]` in seconds. */
function fractionOf({ delay, delayFraction }) {
  if (delayFraction) {
    const [numerator, denominator] = delayFraction;
    if (![numerator, denominator].every((part) => Number.isInteger(part) && part >= 0 && part <= 0xffffffff)) {
      throw new TypeError("delayFraction is two whole numbers, seconds as a fraction");
    }
    return [numerator, denominator];
  }
  if (!(delay >= 0) || delay > 4_000_000) {
    throw new TypeError("a frame needs its delay in milliseconds (or its delayFraction)");
  }
  return Number.isInteger(delay) ? [delay, 1000] : [Math.round(delay * 1000), 1_000_000];
}

/**
 * An animation being written; made by
 * `sublime.createAnimationEncoder(format, options)`.
 */
export class AnimationEncoder {
  #backend;
  #handle;
  #turns;
  #onData;
  #pieces = [];
  #position = 0;
  #failure = null;
  #finished = false;
  #hasFrames = false;

  constructor(backend, handle, format, width, height, onData) {
    this.#backend = backend;
    this.#handle = handle;
    this.#turns = new Turns(backend.asynchronous);
    this.#onData = onData;
    this.format = format;
    this.width = width;
    this.height = height;
  }

  #step(work) {
    return this.#turns.run(() => {
      if (this.#failure) {
        throw this.#failure;
      }
      const failed = (error) => {
        this.#failure = error;
        throw error;
      };
      try {
        const result = work();
        return result instanceof Promise ? result.catch(failed) : result;
      } catch (error) {
        return failed(error);
      }
    });
  }

  /** What holds the pixels given, and their bytes; throws when they are no canvas of this size. */
  #canvas(pixels) {
    const held = ArrayBuffer.isView(pixels) || pixels instanceof ArrayBuffer ? { data: pixels } : pixels;
    const { data } = held;
    if ((held.width ?? this.width) !== this.width || (held.height ?? this.height) !== this.height) {
      throw new Error(`a frame must be ${this.width} by ${this.height}, not ${held.width} by ${held.height}`);
    }
    const view = data instanceof ArrayBuffer ? new Uint8Array(data)
      : ArrayBuffer.isView(data) ? new Uint8Array(data.buffer, data.byteOffset, data.byteLength) : null;
    if (!view || view.length !== this.width * this.height * 4) {
      throw new Error("a frame is width times height RGBA pixels");
    }
    return { held, view };
  }

  /** Bytes of the file made so far; see `addFrame`. */
  get size() {
    return this.#position;
  }

  /**
   * Shows the encoder a frame before the first `addFrame`, for a GIF of one
   * palette: call it with every frame (or some of them) and then add them
   * all. The palette is chosen for every pixel shown, and every frame is set
   * in it; without `observe` each frame has a palette of its own where it
   * needs one. APNG and WebP keep every colour and pass over it. A promise
   * on the threaded loader.
   */
  observe(pixels) {
    if (this.#finished) {
      throw new Error("the encoder is finished");
    }
    if (this.#hasFrames) {
      throw new Error("frames are observed before the first is added");
    }
    const { view } = this.#canvas(pixels);
    const bytes = this.#backend.asynchronous ? view.slice() : view;
    return this.#step(() => then(this.#backend.framesObserve(this.#handle, bytes), (answer) => {
      if (answer.code !== 0) {
        throw new Error(`the frame was not observed: ${answer.message}`);
      }
    }));
  }

  #take(bytes) {
    if (!bytes.length) {
      return undefined;
    }
    const position = this.#position;
    this.#position += bytes.length;
    if (this.#onData) {
      return this.#onData(bytes, position);
    }
    this.#pieces.push(bytes);
    return undefined;
  }

  /**
   * Adds a frame: `pixels` the whole canvas as RGBA, alpha not
   * premultiplied (a `Uint8ClampedArray` or other typed array, an
   * `ImageData`, or a frame of `nextFrame`), and `{ delay }` in
   * milliseconds or `{ delayFraction: [numerator, denominator] }` in
   * seconds, which a frame of `nextFrame` brings with it. `changed` may say
   * which part differs from the frame before, to save looking at the rest.
   * The pixels are not kept: the array can be drawn into again once this
   * returns. A promise on the threaded loader.
   *
   * A frame is written when the one after it is known (which decides what
   * becomes of it): each call writes the frame before, so `onData` and
   * `size` are always one frame behind, and `size` never shrinks. A search
   * for a file under some size can `close()` as soon as `size` is over it.
   */
  addFrame(pixels, timing = {}) {
    if (this.#finished) {
      throw new Error("the encoder is finished");
    }
    const { held, view } = this.#canvas(pixels);
    // A delay given beside a frame stands in place of the frame's own.
    const fraction = fractionOf(timing.delay === undefined && timing.delayFraction === undefined ? held : timing);
    this.#hasFrames = true;
    const changed = timing.changed ?? { x: 0, y: 0, width: 0, height: 0 };
    // On the threaded loader the frame waits its turn: it is copied now.
    const bytes = this.#backend.asynchronous ? view.slice() : view;
    return this.#step(() => then(this.#backend.framesAdd(this.#handle, bytes, fraction, changed), (answer) => {
      if (answer.code !== 0) {
        throw new Error(`the frame was not added: ${answer.message}`);
      }
      return then(this.#take(answer.bytes), () => undefined);
    }));
  }

  /**
   * Ends the file: `{ bytes, losses }`, the whole file (null with `onData`,
   * which got it) and what the format could not hold, in words. With
   * `onData` the last call may be for a position already written: the count
   * of frames or the size at the file's start. A promise on the threaded
   * loader.
   */
  finish() {
    if (this.#finished) {
      throw new Error("the encoder is finished");
    }
    this.#finished = true;
    return this.#step(() => then(this.#backend.framesFinish(this.#handle), (answer) => {
      if (answer.code !== 0) {
        throw new Error(`the animation was not finished: ${answer.message}`);
      }
      const { patch, losses } = JSON.parse(answer.message);
      return then(this.#take(answer.bytes), () => {
        if (this.#onData) {
          const written = patch ? this.#onData(Uint8Array.from(patch.bytes), patch.offset) : undefined;
          return then(written, () => ({ bytes: null, losses }));
        }
        const bytes = new Uint8Array(this.#position);
        let at = 0;
        for (const piece of this.#pieces) {
          bytes.set(piece, at);
          at += piece.length;
        }
        if (patch) {
          bytes.set(patch.bytes, patch.offset);
        }
        this.#pieces = [];
        return { bytes, losses };
      });
    }));
  }

  /** Drops the encoder without ending the file. */
  close() {
    if (!this.#finished) {
      this.#finished = true;
      this.#pieces = [];
      this.#backend.framesClose(this.#handle);
    }
  }
}

/** A palette as RGBA bytes: from those, or from a list of `[r, g, b]` or `[r, g, b, a]`. */
function paletteOf(palette) {
  const bytes = ArrayBuffer.isView(palette) ? new Uint8Array(palette.buffer, palette.byteOffset, palette.byteLength)
    : Uint8Array.from(palette.flatMap(([red, green, blue, alpha = 255]) => [red, green, blue, alpha]));
  if (!bytes.length || bytes.length % 4 || bytes.length > 1024) {
    throw new Error("a palette is 1 to 256 colours, RGBA");
  }
  return bytes;
}

/** Opens an encoder; see `Sublime.createAnimationEncoder`. */
export function createAnimationEncoder(backend, format, options = {}) {
  const {
    width, height, plays = 0, alpha = true, frameCount = 0, colors = 256, lossy = 0, palette = null, mergeRepeats = false, onData = null, ...rest
  } = options;
  const isCount = (value) => Number.isInteger(value) && value >= 0 && value <= 0xffffffff;
  if (!isCount(width) || !isCount(height) || !width || !height) {
    throw new Error("an animation encoder needs its width and height");
  }
  if (!isCount(plays) || !isCount(frameCount)) {
    throw new Error("plays and frameCount are whole numbers");
  }
  if (!isCount(colors) || colors < 2 || colors > 256) {
    throw new Error("colors is a whole number from 2 to 256");
  }
  if (!isCount(lossy) || lossy > 200) {
    throw new Error("lossy is a whole number from 0 to 200");
  }
  const table = palette ? paletteOf(palette) : new Uint8Array(0);
  const known = ["quality", "dither", "effort"];
  const strange = Object.keys(rest).filter((name) => !known.includes(name));
  if (strange.length) {
    throw new Error(`an animation encoder has no option ${strange.join(", ")}`);
  }
  const text = Object.entries(rest)
    .filter(([, value]) => value !== undefined && value !== null)
    .map(([name, value]) => `${name}=${value}`)
    .join("\n");
  const flags = (alpha ? 0 : 1) | (mergeRepeats ? 2 : 0);
  const settings = { width, height, plays, frames: frameCount, flags, colors, lossy, format: String(format), options: text, palette: table };
  return then(backend.framesOpen(settings), ({ handle, message }) => {
    if (handle < 0) {
      throw new Error(`the encoder was not made: ${message}`);
    }
    return new AnimationEncoder(backend, handle, format, width, height, onData);
  });
}

/** The module's animation calls on its exports, for the plain loader; `getExports` throws once the module they were opened on is gone. */
export function exportsAnimationBackend(getExports) {
  const message = () => {
    const exports = getExports();
    return new TextDecoder().decode(new Uint8Array(exports.memory.buffer, exports.message_ptr() >>> 0, exports.message_len() >>> 0));
  };
  const output = () => {
    const exports = getExports();
    return new Uint8Array(exports.memory.buffer, exports.output_ptr() >>> 0, exports.output_len() >>> 0).slice();
  };
  const place = (bytes) => {
    const exports = getExports();
    const pointer = exports.alloc(bytes.length) >>> 0;
    new Uint8Array(exports.memory.buffer, pointer, bytes.length).set(bytes);
    return pointer;
  };
  return {
    asynchronous: false,
    animOpen: (bytes, maxPixels) => {
      // The module takes the buffer over.
      const handle = getExports().anim_open(place(bytes), bytes.length, maxPixels);
      return { handle, message: message() };
    },
    animNext: (handle) => {
      const code = getExports().anim_next(handle);
      return { code, message: message(), bytes: output() };
    },
    animRewind: (handle) => {
      const code = getExports().anim_rewind(handle);
      return { code, message: message() };
    },
    animClose: (handle) => getExports().anim_close(handle),
    framesOpen: ({ width, height, plays, frames, flags, colors, lossy, format, options, palette }) => {
      const exports = getExports();
      const formatBytes = new TextEncoder().encode(format);
      const optionBytes = new TextEncoder().encode(options);
      const formatPointer = place(formatBytes);
      const optionsPointer = place(optionBytes);
      const palettePointer = place(palette);
      const handle = exports.frames_open(
        width, height, plays, frames, flags, colors, lossy,
        formatPointer, formatBytes.length, optionsPointer, optionBytes.length, palettePointer, palette.length,
      );
      exports.dealloc(palettePointer, palette.length);
      exports.dealloc(optionsPointer, optionBytes.length);
      exports.dealloc(formatPointer, formatBytes.length);
      return { handle, message: message() };
    },
    framesObserve: (handle, bytes) => {
      const exports = getExports();
      const pointer = place(bytes);
      const code = exports.frames_observe(handle, pointer, bytes.length);
      exports.dealloc(pointer, bytes.length);
      return { code, message: message() };
    },
    framesAdd: (handle, bytes, [numerator, denominator], { x, y, width, height }) => {
      const exports = getExports();
      const pointer = place(bytes);
      const code = exports.frames_add(handle, pointer, bytes.length, numerator, denominator, x, y, width, height);
      exports.dealloc(pointer, bytes.length);
      return { code, message: message(), bytes: output() };
    },
    framesFinish: (handle) => {
      const code = getExports().frames_finish(handle);
      return { code, message: message(), bytes: output() };
    },
    framesClose: (handle) => getExports().frames_close(handle),
  };
}
