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

export function failure(message) {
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
 * Bytes of a `Blob` read at once while a file is read through from one
 * range to the next: the module asks for a megabyte at a time, and each
 * read of a `Blob` costs a turn of the event loop or more (in Chrome, a
 * round trip to the browser's process), which on a busy machine is
 * milliseconds whatever its length.
 */
const BLOCK = 4 << 20;

/**
 * Reads of a `Blob`'s slices, each into a buffer of its own
 * (`arrayBuffer()`). Not a BYOB reader into one buffer used again, as
 * 1.4.1 read: in Chrome 158 a BYOB read of a `Blob`'s stream was seen to
 * never settle, at random, some hundreds of reads into a file, on a page
 * and in a worker alike, and the decoding with it. A block's buffer is
 * garbage once the next is read: 160 of them for an hour's WAV.
 */
function slices(blob) {
  return async (offset, length) => new Uint8Array(await blob.slice(offset, offset + length).arrayBuffer());
}

/**
 * A reader of `source`: a `Blob` (a `File`), or `{ size, read(offset,
 * length) }` whose `read` returns the bytes or a promise of them. What a
 * read returns is good until the next read (the module copies it at
 * once).
 *
 * A `Blob` is read as asked until two reads follow one another; from
 * then on a block of `BLOCK` bytes at a time, the next block read while
 * the module decodes the one before. In a worker the blocks are read
 * with `FileReaderSync`, which takes no turn of the event loop.
 */
export function reader(source) {
  const isBlob = typeof Blob !== "undefined" && source instanceof Blob;
  if (!isBlob) {
    if (!source || typeof source.read !== "function" || !(source.size >= 0)) {
      throw new TypeError("the source must be a Blob, a File, or { size, read(offset, length) }");
    }
    return async (offset, length) => view(await source.read(offset, length));
  }
  const size = source.size;
  const sync = typeof FileReaderSync === "function" ? new FileReaderSync() : null;
  const read = slices(source);
  /** The bytes last read, `{ start, bytes }`, and the block being read after them. */
  let block = null;
  let ahead = null;
  /** Where the last read asked for ended. */
  let end = -1;
  return async (offset, length) => {
    if (block && offset >= block.start && offset + length <= block.start + block.bytes.length) {
      end = offset + length;
      return block.bytes.subarray(offset - block.start, offset - block.start + length);
    }
    const onward = offset === end;
    end = offset + length;
    const wanted = onward ? Math.max(length, Math.min(BLOCK, size - offset)) : length;
    if (sync) {
      block = { start: offset, bytes: new Uint8Array(sync.readAsArrayBuffer(source.slice(offset, offset + wanted))) };
      return block.bytes.subarray(0, length);
    }
    let reading;
    if (ahead && ahead.start === offset && ahead.length >= length) {
      reading = ahead.reading;
    } else {
      // Not where the block ahead starts: that one is dropped, and this
      // range read on its own.
      reading = read(offset, wanted);
    }
    ahead = null;
    block = { start: offset, bytes: await reading };
    const next = offset + block.bytes.length;
    if (onward && next < size) {
      const nextLength = Math.min(BLOCK, size - next);
      ahead = { start: next, length: nextLength, reading: read(next, nextLength) };
      // Met when it is taken, or not at all.
      ahead.reading.catch(() => {});
    }
    return block.bytes.subarray(0, length);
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
 * What a reading is asked for, checked: `{ start, end, chunkFrames }`
 * (seconds, NaN for none; frames a chunk) and `track` (the audio track,
 * from one; 0 for the first).
 */
function settings({ start, end, chunkFrames, track } = {}) {
  const frames = chunkFrames === undefined ? CHUNK_FRAMES : Math.floor(Number(chunkFrames));
  if (!(frames >= 1 && frames <= 0xFFFFFFFF)) {
    throw new RangeError("chunkFrames must be a whole number of frames, 1 or more");
  }
  // The audio track of a file that has several, from 0; the module
  // counts from one, and takes 0 for "the first".
  if (track !== undefined && track !== null && !(Number.isInteger(track) && track >= 0 && track < 0xFFFFFFFF)) {
    throw new RangeError("track must be the place of an audio track among the file's audio tracks, from 0");
  }
  const wanted = track === undefined || track === null ? 0 : track + 1;
  return { start: seconds(start, "start"), end: seconds(end, "end"), chunkFrames: frames, track: wanted };
}

/** The warnings in what the module says when a span is decoded. */
export function warningsOf(message) {
  try {
    return JSON.parse(message).warnings ?? [];
  } catch {
    // A module that says nothing at the end.
    return [];
  }
}

/**
 * Runs one reading on the module's calls: opens it, feeds what it asks
 * for, and yields each answer that is not a request for bytes
 * (`{ info }`, `{ chunk }`), then `{ done }`. Closes the reading however
 * it ends.
 */
async function* run(backend, source, { start, end, chunkFrames, track }, probe) {
  const read = reader(source);
  const opened = await backend.decodeOpen(source.size, start, end, chunkFrames, probe, track);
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
        yield { done: { read: answer.read, held: answer.held, warnings: warningsOf(answer.message) } };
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
 * The answers of one reading, the same wherever it runs: on the module's
 * calls here (the plain loader), or as a stream from where the module is
 * (`backend.stream(source, settings, probe)`: the threaded loader's
 * conversion worker, which reads a `Blob` itself).
 */
function answersOf(backend, source, options, probe) {
  const isBlob = typeof Blob !== "undefined" && source instanceof Blob;
  if (!isBlob && (!source || typeof source.read !== "function" || !(source.size >= 0))) {
    throw new TypeError("the source must be a Blob, a File, or { size, read(offset, length) }");
  }
  const checked = settings(options);
  return backend.stream ? backend.stream(source, checked, probe) : run(backend, source, checked, probe);
}

/**
 * What an audio file is, read from its start (and for Ogg its last page)
 * without decoding it; see `Sublime.probeAudio`.
 */
export async function probeAudio(backend, source, options = {}) {
  const answers = answersOf(backend, source, { track: options.track }, true);
  try {
    for await (const answer of answers) {
      if (answer.info) {
        return answer.info;
      }
    }
  } finally {
    await answers.return();
  }
  throw new AudioDecodeError({ code: "failed", message: "the file was not described" });
}

/**
 * An audio file decoded a chunk at a time; see `Sublime.decodeAudio`.
 * With `onChunk`, a promise of the summary once every chunk was handed to
 * it (and awaited, when it returns a promise); without, an async iterator
 * of the chunks, with `info` (a promise of the description) and the
 * summary as `summary` once it is done.
 *
 * The reading starts at once and runs up to the description, so `info`
 * settles whether or not the iterator is ever stepped; nothing is
 * decoded until it is. A reading neither run to its end nor left
 * (`break`, `return()`) stays open.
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
  let answers;
  try {
    answers = answersOf(backend, source, options, false);
  } catch (error) {
    // Refused before it started: `info` and the first step say why.
    answers = (async function* refused() {
      throw error;
    })();
  }
  /** One answer of the reading: a chunk for the caller, or null to go on. */
  const take = async (value) => {
    if (value.info) {
      described(value.info);
    } else if (value.chunk) {
      return value.chunk;
    } else if (value.done) {
      const description = await info;
      decoding.summary = { ...description, ...value.done };
    }
    return null;
  };
  // The first answer at once: the description, or why there is none.
  let head = answers.next().then(async (step) => {
    if (!step.done && step.value.info) {
      await take(step.value);
      return null;
    }
    return step;
  });
  head.catch(failed);
  const decoding = {
    info,
    summary: null,
    async next() {
      try {
        if (head) {
          const first = head;
          head = null;
          const step = await first;
          if (step) {
            if (step.done) {
              return { value: undefined, done: true };
            }
            const chunk = await take(step.value);
            if (chunk) {
              return { value: chunk, done: false };
            }
          }
        }
        for (;;) {
          const { value, done } = await answers.next();
          if (done) {
            return { value: undefined, done: true };
          }
          const chunk = await take(value);
          if (chunk) {
            return { value: chunk, done: false };
          }
        }
      } catch (error) {
        failed(error);
        throw error;
      }
    },
    async return(value) {
      // After the first answer: a generator that is running is not
      // returned from, so wait for it to stop where it is.
      await head?.catch(() => {});
      head = null;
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
    decodeOpen: (length, start, end, chunkFrames, probe, track = 0) => {
      const handle = getExports().decode_open(length, start, end, chunkFrames, probe ? 1 : 0, track);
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
