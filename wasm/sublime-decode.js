// Audio for Sublime in the browser: a file decoded to samples a chunk at a
// time without ever being held, shared by `sublime.js` and
// `sublime-threads.js` (which hand this file a `backend`: the module's
// decode exports, called directly or through the conversion worker).
//
// The module asks for the file a range at a time (a megabyte or so), reads
// what it needs of it, and lets it go; the samples come out as planar
// 32-bit floats at the file's own rate, never resampled, a chunk at a
// time. An hour of stereo audio is never more than a slice of the file and
// a chunk of samples in memory, where `decodeAudioData` holds 1.4 GB of it.

const DONE = 0;
const FAILED = 1;
const NEED = 5;
const INFO = 6;
const CHUNK = 7;

/** The frames of a chunk when none are asked for. */
const CHUNK_FRAMES = 1 << 16;

/** An error the module named: `code` is one of `codec-unsupported` (with `codec`), `damaged`, `not-audio`, `range-invalid`, `failed`. */
export class AudioDecodeError extends Error {
  constructor({ code = "failed", message = "the audio could not be decoded", codec } = {}) {
    super(message);
    this.name = "AudioDecodeError";
    this.code = code;
    if (codec !== undefined) {
      this.codec = codec;
    }
  }
}

function failure(message) {
  let fields;
  try {
    fields = JSON.parse(message);
  } catch {
    fields = { code: "failed", message };
  }
  return new AudioDecodeError(fields);
}

/** The bytes of whatever holds them, as a view. */
function view(data) {
  if (data instanceof Uint8Array) {
    return data;
  }
  if (ArrayBuffer.isView(data)) {
    return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
  }
  if (data instanceof ArrayBuffer) {
    return new Uint8Array(data);
  }
  throw new TypeError("what read returns must be a typed array, a DataView, or an ArrayBuffer");
}

/**
 * A reader of `source`: a `Blob` (a `File`), whose reads all go into one
 * buffer, good until the next read (the module copies each at once), or
 * `{ size, read(offset, length) }` whose `read` returns the bytes or a
 * promise of them. Reading a `Blob` a slice at a time into a new buffer
 * each would leave a file's length of garbage behind it.
 */
function reader(source) {
  const isBlob = typeof Blob !== "undefined" && source instanceof Blob;
  if (!isBlob) {
    if (!source || typeof source.read !== "function" || !(source.size >= 0)) {
      throw new TypeError("the source must be a Blob, a File, or { size, read(offset, length) }");
    }
    return async (offset, length) => view(await source.read(offset, length));
  }
  let buffer = null;
  let byob = typeof source.stream === "function";
  return async (offset, length) => {
    const slice = source.slice(offset, offset + length);
    let stream = null;
    if (byob) {
      try {
        stream = slice.stream().getReader({ mode: "byob" });
      } catch {
        byob = false;
      }
    }
    if (!stream) {
      return new Uint8Array(await slice.arrayBuffer());
    }
    if (!buffer || buffer.byteLength < length) {
      buffer = new ArrayBuffer(length);
    }
    let filled = 0;
    try {
      while (filled < length) {
        const { value, done } = await stream.read(new Uint8Array(buffer, filled, length - filled));
        if (value) {
          buffer = value.buffer;
          filled += value.byteLength;
        }
        if (done) {
          break;
        }
      }
    } catch (error) {
      buffer = null;
      throw error;
    } finally {
      stream.releaseLock();
    }
    return new Uint8Array(buffer, 0, filled);
  };
}

/** Seconds as the module takes them: NaN for none. */
function seconds(value, what) {
  if (value === undefined || value === null) {
    return NaN;
  }
  const number = Number(value);
  if (Number.isNaN(number)) {
    throw new AudioDecodeError({ code: "range-invalid", message: `${what} must be a number of seconds` });
  }
  return number;
}

/**
 * Runs one reading: opens it, feeds what it asks for, and yields each
 * answer that is not a request for bytes (`{ info }`, `{ chunk }`), then
 * `{ done }`. Closes the reading however it ends.
 */
async function* run(backend, source, { start, end, chunkFrames, probe }) {
  const read = reader(source);
  const frames = chunkFrames === undefined ? CHUNK_FRAMES : Math.floor(Number(chunkFrames));
  if (!(frames >= 1 && frames <= 0xFFFFFFFF)) {
    throw new RangeError("chunkFrames must be a whole number of frames, 1 or more");
  }
  const opened = await backend.decodeOpen(source.size, seconds(start, "start"), seconds(end, "end"), frames, probe);
  if (opened.handle < 0) {
    throw failure(opened.message);
  }
  const handle = opened.handle;
  try {
    let sampleRate = 0;
    for (;;) {
      const answer = await backend.decodeStep(handle);
      if (answer.code === NEED) {
        const { offset, length } = answer.need;
        const bytes = await read(offset, length);
        if (bytes.length !== length) {
          throw new AudioDecodeError({ code: "failed", message: `the source gave ${bytes.length} bytes at ${offset}, not the ${length} asked for` });
        }
        const fed = await backend.decodeFeed(handle, offset, bytes);
        if (fed.code !== 0) {
          throw new AudioDecodeError({ code: "failed", message: fed.message });
        }
      } else if (answer.code === INFO) {
        const info = JSON.parse(answer.message);
        sampleRate = info.sampleRate;
        yield { info };
      } else if (answer.code === CHUNK) {
        yield { chunk: { channels: answer.channels, sampleRate, frameOffset: answer.at } };
      } else if (answer.code === DONE) {
        let warnings = [];
        try {
          warnings = JSON.parse(answer.message).warnings ?? [];
        } catch {
          // A module that says nothing at the end.
        }
        yield { done: { read: answer.read, held: answer.held, warnings } };
        return;
      } else {
        throw failure(answer.message);
      }
    }
  } finally {
    await backend.decodeClose(handle);
  }
}

/**
 * What an audio file is, read from its start (and for Ogg its last page)
 * without decoding it; see `Sublime.probeAudio`.
 */
export async function probeAudio(backend, source) {
  for await (const answer of run(backend, source, { probe: true })) {
    if (answer.info) {
      return answer.info;
    }
  }
  throw new AudioDecodeError({ code: "failed", message: "the file was not described" });
}

/**
 * An audio file decoded a chunk at a time; see `Sublime.decodeAudio`.
 * With `onChunk`, a promise of the summary once every chunk was handed to
 * it (and awaited, when it returns a promise); without, an async iterator
 * of the chunks, with `info` (a promise of the description) and the
 * summary as `summary` once it is done.
 */
export function decodeAudio(backend, source, options = {}) {
  const { onChunk } = options;
  let described;
  let failed;
  const info = new Promise((resolve, reject) => {
    described = resolve;
    failed = reject;
  });
  // Nobody may ask for it: its rejection is not unhandled.
  info.catch(() => {});
  const answers = run(backend, source, options);
  const decoding = {
    info,
    summary: null,
    async next() {
      try {
        for (;;) {
          const { value, done } = await answers.next();
          if (done) {
            return { value: undefined, done: true };
          }
          if (value.info) {
            described(value.info);
          } else if (value.chunk) {
            return { value: value.chunk, done: false };
          } else if (value.done) {
            const description = await info;
            decoding.summary = { ...description, ...value.done };
          }
        }
      } catch (error) {
        failed(error);
        throw error;
      }
    },
    async return(value) {
      await answers.return();
      failed(new AudioDecodeError({ code: "failed", message: "the decoding was stopped" }));
      return { value, done: true };
    },
    [Symbol.asyncIterator]() {
      return decoding;
    },
  };
  if (typeof onChunk !== "function") {
    return decoding;
  }
  return (async () => {
    for await (const chunk of decoding) {
      await onChunk(chunk);
    }
    return decoding.summary;
  })();
}

/** Planar channels out of one buffer of `count` channels end to end. */
export function channelsOf(buffer, count, frames) {
  const channels = [];
  for (let channel = 0; channel < count; channel += 1) {
    channels.push(new Float32Array(buffer, channel * frames * 4, frames));
  }
  return channels;
}

/** The decode calls on a module's exports: what the plain loader's backend is made of. */
export function exportsDecodeBackend(getExports) {
  const message = () => {
    const exports = getExports();
    return new TextDecoder().decode(new Uint8Array(exports.memory.buffer, exports.message_ptr() >>> 0, exports.message_len() >>> 0));
  };
  const channels = new Map();
  return {
    decodeOpen: (length, start, end, chunkFrames, probe) => {
      const handle = getExports().decode_open(length, start, end, chunkFrames, probe ? 1 : 0);
      return { handle, message: handle < 0 ? message() : "" };
    },
    decodeFeed: (handle, offset, bytes) => {
      const exports = getExports();
      const pointer = exports.alloc(bytes.length) >>> 0;
      new Uint8Array(exports.memory.buffer, pointer, bytes.length).set(bytes);
      // The module takes the buffer over.
      const code = exports.decode_feed(handle, offset, pointer, bytes.length);
      return { code, message: code ? message() : "" };
    },
    decodeStep: (handle) => {
      const exports = getExports();
      const code = exports.decode_advance(handle);
      if (code === NEED) {
        return { code, need: { offset: exports.decode_need_offset(handle), length: exports.decode_need_length(handle) } };
      }
      if (code === INFO) {
        const text = message();
        channels.set(handle, JSON.parse(text).channels);
        return { code, message: text };
      }
      if (code === CHUNK) {
        const frames = exports.decode_chunk_frames(handle) >>> 0;
        const count = channels.get(handle) ?? 0;
        // One buffer for the chunk, a view of it a channel.
        const all = new Float32Array(frames * count);
        for (let channel = 0; channel < count; channel += 1) {
          const pointer = exports.decode_chunk_ptr(handle, channel) >>> 0;
          all.set(new Float32Array(exports.memory.buffer, pointer, frames), channel * frames);
        }
        return { code, at: exports.decode_chunk_at(handle), channels: channelsOf(all.buffer, count, frames) };
      }
      if (code === DONE) {
        return { code, read: exports.decode_read(handle), held: exports.decode_held(handle), message: message() };
      }
      return { code, message: message() };
    },
    decodeClose: (handle) => {
      channels.delete(handle);
      getExports().decode_close(handle);
    },
  };
}

export { DONE, FAILED, NEED, INFO, CHUNK };
