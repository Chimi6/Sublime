// Sublime with threads: the worker's side. `sublime-threads.js` starts
// this file in every worker it makes and tells each, in its first message,
// which of two things it is:
//
// - the conversion worker: holds the module's first instance and answers
//   the page's calls (convert, formats, addFont, ...). It is a worker
//   because a conversion waits for its threads, and a page's main thread
//   may not wait;
// - a pool worker: one thread of the module to be. It instantiates the
//   same compiled module on the same shared memory and sleeps on a word of
//   the control block until `thread-spawn` hands it a thread to run.
//
// A plain script with no imports or exports, so it starts as a classic
// worker in every browser that has shared memory, and under node's
// worker_threads. It also runs the two unthreaded modules (one worker, no
// pool), which is how a page without cross-origin isolation gets the same
// asynchronous API.
//
// The control block is an Int32Array over a SharedArrayBuffer:
//   [0] the last thread id given out
//   [1] a counter bumped whenever a pool worker goes back to sleep
//   [2] the most pool workers busy at once, so far
//   [3] pool workers busy now
//   [4] how often a thread found the pool busy and asked for a worker
//   [5] never written: what the tests' forced crash sleeps on
//   [8 + 4 * slot + 0] the slot's state (below)
//   [8 + 4 * slot + 1] the thread id to run
//   [8 + 4 * slot + 2] the argument `wasi_thread_start` takes
"use strict";

(function () {
  const STATUS = ["converted", "failed", "converted-with-loss", "no-path", "unknown-format"];

  // A pool slot's states.
  const STARTING = 0;
  const IDLE = 1;
  const CLAIMED = 2;
  const RUNNING = 3;
  const SLOTS = 8;
  const SLOT_WORDS = 4;

  // WASI's error numbers, the few the stubs return.
  const EAGAIN = 6;
  const EBADF = 8;
  const ENOENT = 44;

  // `thread-spawn` with every pool worker busy. A worker is idle again a
  // moment after its thread's work is joined, so the first wait is short.
  // Past it, waiting for a thread to end was seen to be no use (it seems
  // the C library keeps its thread list locked while it spawns, and a
  // thread that ends needs that lock). So the page is asked for one more
  // worker (it starts one while there are slots left), and past the long
  // wait the spawn fails, which the module's standard library turns into
  // a panic: a crash, reported.
  const SPAWN_PATIENCE_MS = 4;
  const SPAWN_WAIT_MS = 20000;

  // What the module's standard library reads of its environment: the stack
  // of each thread it starts. The same 2 MiB the command line's threads get.
  const ENVIRONMENT = ["RUST_MIN_STACK=2097152"];

  /**
   * The shared memory's buffer, long enough to hold `end`. One thread grows
   * the memory and another's `memory.buffer` can go on being the shorter
   * buffer of before (V8 tells the other threads, and each takes it in when
   * it next enters a function; a worker that was still starting may not have
   * been told at all). A view past its end throws, so where the buffer is
   * too short the memory is grown by nothing, which brings this thread up
   * to date, and read again.
   */
  function reaching(memory, end) {
    if (end > memory.buffer.byteLength) {
      memory.grow(0);
    }
    return memory.buffer;
  }

  /** What the module wrote to standard output and error: a panic's message. */
  let said = "";

  /** The progress callback of the call under way, if it asked for one. */
  let progressHook = null;

  /**
   * The module's own import: a long call's progress (`sublime.progress`,
   * once each whole percent at most), posted to the page for the call
   * that asked for it.
   */
  function progressImport() {
    return { progress: (fraction) => progressHook?.(fraction) };
  }

  /**
   * The imports of the threaded module: the fourteen functions the Rust
   * standard library and its C library ask of a WASI host, the memory, and
   * the progress import. Nothing here reaches a file, the network, or the
   * page but that progress.
   */
  function imports(memory, control, slots, post) {
    // A view for the `length` bytes at `pointer`, and those bytes.
    const view = (pointer, length) => new DataView(reaching(memory, (pointer >>> 0) + length));
    const bytes = (pointer, length) => new Uint8Array(reaching(memory, (pointer >>> 0) + (length >>> 0)), pointer >>> 0, length >>> 0);
    const encoded = ENVIRONMENT.map((entry) => new TextEncoder().encode(`${entry}\0`));
    return {
      env: { memory },
      sublime: progressImport(),
      wasi: {
        // The one import threads need: run `wasi_thread_start(id, argument)`
        // on another thread, and return the id (or a negative error). The
        // thread is a pool worker asleep on its slot; this wakes it.
        "thread-spawn": (argument) => {
          const began = Date.now();
          let asked = false;
          for (;;) {
            const generation = Atomics.load(control, 1);
            for (let slot = 0; slot < slots; slot += 1) {
              const state = SLOTS + SLOT_WORDS * slot;
              if (Atomics.compareExchange(control, state, IDLE, CLAIMED) !== IDLE) {
                continue;
              }
              // Ids are positive and below 2^29 (the C library's lock words
              // keep the top bits).
              const id = ((Atomics.add(control, 0, 1) >>> 0) % 0x1ffffffe) + 1;
              Atomics.store(control, state + 1, id);
              Atomics.store(control, state + 2, argument);
              const busy = Atomics.add(control, 3, 1) + 1;
              if (busy > Atomics.load(control, 2)) {
                Atomics.store(control, 2, busy);
              }
              Atomics.store(control, state, RUNNING);
              Atomics.notify(control, state);
              return id;
            }
            const waited = Date.now() - began;
            if (waited >= SPAWN_WAIT_MS) {
              return -EAGAIN;
            }
            if (waited < SPAWN_PATIENCE_MS) {
              Atomics.wait(control, 1, generation, SPAWN_PATIENCE_MS);
              continue;
            }
            if (!asked) {
              // A message reaches the page though this thread sleeps on.
              asked = true;
              Atomics.add(control, 4, 1);
              post({ kind: "starved" });
            }
            Atomics.wait(control, 1, generation, 250);
          }
        },
      },
      wasi_snapshot_preview1: {
        // Seeds of the standard library's hash maps.
        random_get: (pointer, length) => {
          const target = bytes(pointer, length);
          const random = new Uint8Array(Math.min(target.length, 65536));
          for (let done = 0; done < target.length; done += random.length) {
            // Not into shared memory directly: browsers refuse a shared view.
            crypto.getRandomValues(random);
            target.set(random.subarray(0, target.length - done), done);
          }
          return 0;
        },
        // The environment: one variable, the threads' stack size.
        environ_sizes_get: (countPointer, sizePointer) => {
          view(countPointer, 4).setUint32(countPointer, encoded.length, true);
          view(sizePointer, 4).setUint32(sizePointer, encoded.reduce((total, entry) => total + entry.length, 0), true);
          return 0;
        },
        environ_get: (listPointer, textPointer) => {
          let text = textPointer >>> 0;
          encoded.forEach((entry, index) => {
            view(listPointer + 4 * index, 4).setUint32(listPointer + 4 * index, text, true);
            bytes(text, entry.length).set(entry);
            text += entry.length;
          });
          return 0;
        },
        // Clocks: the standard library's timed waits. No converter reads one.
        clock_time_get: (clock, _precision, pointer) => {
          const milliseconds = clock === 0 ? Date.now() : performance.now();
          view(pointer, 8).setBigUint64(pointer, BigInt(Math.round(milliseconds * 1e6)), true);
          return 0;
        },
        // Standard output and error: kept, so a crash can say why.
        fd_write: (descriptor, vectors, count, writtenPointer) => {
          let written = 0;
          for (let index = 0; index < count; index += 1) {
            const pointer = view(vectors + 8 * index, 8).getUint32(vectors + 8 * index, true);
            const length = view(vectors + 8 * index, 8).getUint32(vectors + 8 * index + 4, true);
            if (descriptor === 1 || descriptor === 2) {
              // A copy first: a decoder may refuse a view of shared memory.
              said = (said + new TextDecoder().decode(bytes(pointer, length).slice())).slice(-4096);
            }
            written += length;
          }
          view(writtenPointer, 4).setUint32(writtenPointer, written, true);
          return 0;
        },
        // The three standard streams are character devices; nothing else is open.
        fd_fdstat_get: (descriptor, pointer) => {
          if (descriptor > 2) {
            return EBADF;
          }
          bytes(pointer, 24).fill(0);
          view(pointer, 1).setUint8(pointer, 2);
          return 0;
        },
        // No directories are given to the module, so it can open no file:
        // the C library asks for the first one at start and is told there
        // is none, and every path after that fails inside the module.
        fd_prestat_get: () => EBADF,
        fd_prestat_dir_name: () => EBADF,
        path_open: () => ENOENT,
        fd_read: () => EBADF,
        fd_close: () => EBADF,
        // A spinning lock gives way: there is nothing to do but return.
        sched_yield: () => 0,
        // The end of a panic or an abort.
        proc_exit: (code) => {
          throw new Error(`the module exited with code ${code}`);
        },
      },
    };
  }

  /** Why a trap happened: the engine's message and what the module said. */
  function reason(error) {
    const message = error && error.message ? error.message : String(error);
    const words = said.trim();
    said = "";
    return words ? `${message}: ${words}` : message;
  }

  /** A pool worker: sleeps until given a thread, runs it, sleeps again. */
  function pool(post, { module, memory, controlBuffer, slots, slot }) {
    const control = new Int32Array(controlBuffer);
    const state = SLOTS + SLOT_WORDS * slot;
    WebAssembly.instantiate(module, imports(memory, control, slots, post)).then((instance) => {
      Atomics.store(control, state, IDLE);
      // Whoever waits for a worker has one.
      Atomics.add(control, 1, 1);
      Atomics.notify(control, 1);
      post({ kind: "ready" });
      for (;;) {
        let now = Atomics.load(control, state);
        while (now !== RUNNING) {
          Atomics.wait(control, state, now);
          now = Atomics.load(control, state);
        }
        try {
          // The thread's stack was made by the thread that started it,
          // perhaps in pages added since this worker last looked: see
          // `reaching`. Up to date before the module runs here.
          memory.grow(0);
          instance.exports.wasi_thread_start(Atomics.load(control, state + 1), Atomics.load(control, state + 2));
        } catch (error) {
          // A trap on a thread: the memory is not to be trusted and the
          // threads waiting for this one will wait for ever. The page is
          // told, and ends every worker. This one stops here.
          post({ kind: "crashed", message: reason(error) });
          return;
        }
        Atomics.sub(control, 3, 1);
        Atomics.store(control, state, IDLE);
        Atomics.add(control, 1, 1);
        Atomics.notify(control, 1);
      }
    }, (error) => post({ kind: "crashed", message: `a thread could not start: ${reason(error)}` }));
  }

  /** The conversion worker: answers the page's calls on the first instance. */
  function converter(post, listen, { module, memory, controlBuffer, slots, threads }) {
    const shared = Boolean(memory);
    const given = shared ? imports(memory, new Int32Array(controlBuffer), slots, post) : { sublime: progressImport() };
    let exports;
    const buffer = (end) => (shared ? reaching(memory, end) : exports.memory.buffer);
    // Addresses are unsigned; past 2 GiB the i32 an export returns is not.
    const copy = (pointer, length) => new Uint8Array(buffer((pointer >>> 0) + (length >>> 0)), pointer >>> 0, length >>> 0).slice();
    const text = (pointer, length) => new TextDecoder().decode(copy(pointer, length));
    const message = () => text(exports.message_ptr(), exports.message_len());
    const place = (bytes) => {
      const pointer = exports.alloc(bytes.length) >>> 0;
      new Uint8Array(buffer(pointer + bytes.length), pointer, bytes.length).set(bytes);
      return pointer;
    };
    // Calls export `name` with a text and bytes.
    const paired = (name, string, bytes) => {
      const given = new TextEncoder().encode(string);
      const pointer = place(given);
      const bytesPointer = place(bytes);
      const code = exports[name](pointer, given.length, bytesPointer, bytes.length);
      exports.dealloc(bytesPointer, bytes.length);
      exports.dealloc(pointer, given.length);
      return code;
    };
    // What a conversion left in the module, for the page.
    const result = (code) => {
      const status = STATUS[code] ?? "failed";
      const converted = status === "converted" || status === "converted-with-loss";
      const answer = {
        status,
        parts: converted ? exports.output_parts() : 0,
        message: message(),
        warnings: text(exports.warnings_ptr(), exports.warnings_len()),
        report: text(exports.report_ptr(), exports.report_len()),
      };
      if (!converted) {
        answer.bytes = new Uint8Array(0);
      } else if (shared) {
        // The page reads the result out of the shared memory: one copy.
        answer.outputPointer = exports.output_ptr() >>> 0;
        answer.outputLength = exports.output_len() >>> 0;
      } else {
        answer.bytes = copy(exports.output_ptr(), exports.output_len());
      }
      return answer;
    };
    // Audio decoded a chunk at a time (`sublime-decode.js` on the page),
    // each decoding run here from start to end as a stream of messages:
    // the page starts it, the steps run here, a `Blob` is read here, and
    // every chunk goes to the page in a buffer of its own, transferred.
    // At most `ahead` bytes of chunks are sent before the page has taken
    // them; then the decoding waits (`decodeTaken`). Other calls run
    // between its steps. A trap is a crash, as in a call.
    const streams = new Map();
    /**
     * A reader of a Blob, as `sublime-decode.js` reads one: as asked until
     * two reads follow one another, then 4 MiB at a time (a read costs a
     * round trip to the browser's process, whatever its length), with
     * `FileReaderSync` where a worker has it (no turn of the event loop).
     */
    const blobReader = (blob) => {
      const sync = typeof FileReaderSync === "function" ? new FileReaderSync() : null;
      let block = null;
      let end = -1;
      return async (offset, length) => {
        if (block && offset >= block.start && offset + length <= block.start + block.bytes.length) {
          end = offset + length;
          return block.bytes.subarray(offset - block.start, offset - block.start + length);
        }
        const wanted = offset === end ? Math.max(length, Math.min(4 << 20, blob.size - offset)) : length;
        end = offset + length;
        const slice = blob.slice(offset, offset + wanted);
        const bytes = new Uint8Array(sync ? sync.readAsArrayBuffer(slice) : await slice.arrayBuffer());
        block = { start: offset, bytes };
        return bytes.subarray(0, length);
      };
    };
    const decodeRun = async ({ stream: id, source, length, start, end, chunkFrames, probe, track = 0, ahead }) => {
      // `waiting`: bytes sent and not yet taken, `sizes` each chunk's.
      const state = { waiting: 0, sizes: [], stopped: false, wake: null, bytes: null };
      streams.set(id, state);
      const readBlob = source ? blobReader(source) : null;
      const say = (fields, transfer = []) => post({ kind: "decode", stream: id, ...fields }, transfer);
      const failed = (code, text) => say({ type: "failed", message: JSON.stringify({ code, message: text }) });
      const waitFor = () => new Promise((resolve) => {
        state.wake = resolve;
      });
      let handle = -1;
      try {
        handle = exports.decode_open(length, start, end, chunkFrames, probe ? 1 : 0, track);
        if (handle < 0) {
          say({ type: "failed", message: message() });
          return;
        }
        let channels = 0;
        for (;;) {
          while (!state.stopped && state.waiting >= ahead) {
            await waitFor();
          }
          if (state.stopped) {
            return;
          }
          const code = exports.decode_advance(handle);
          if (code === 5) {
            const offset = exports.decode_need_offset(handle);
            const wanted = exports.decode_need_length(handle);
            let bytes;
            if (source) {
              try {
                bytes = await readBlob(offset, wanted);
              } catch (error) {
                failed("failed", `the file could not be read: ${error && error.message ? error.message : error}`);
                return;
              }
            } else {
              state.bytes = null;
              say({ type: "need", offset, length: wanted });
              while (!state.stopped && state.bytes === null) {
                await waitFor();
              }
              bytes = state.bytes;
              state.bytes = null;
            }
            if (state.stopped || !bytes) {
              return;
            }
            if (bytes.length !== wanted) {
              failed("failed", `the source gave ${bytes.length} bytes at ${offset}, not the ${wanted} asked for`);
              return;
            }
            // The module takes the buffer over.
            if (exports.decode_feed(handle, offset, place(bytes), bytes.length) !== 0) {
              failed("failed", message());
              return;
            }
          } else if (code === 6) {
            const text = message();
            channels = JSON.parse(text).channels;
            say({ type: "info", message: text });
          } else if (code === 7) {
            const frames = exports.decode_chunk_frames(handle) >>> 0;
            // The channels end to end, out of the module's memory.
            const all = new Float32Array(frames * channels);
            for (let channel = 0; channel < channels; channel += 1) {
              const pointer = exports.decode_chunk_ptr(handle, channel) >>> 0;
              all.set(new Float32Array(buffer(pointer + frames * 4), pointer, frames), channel * frames);
            }
            state.waiting += all.byteLength;
            state.sizes.push(all.byteLength);
            say({ type: "chunk", at: exports.decode_chunk_at(handle), frames, buffer: all.buffer }, [all.buffer]);
          } else if (code === 0) {
            say({ type: "done", read: exports.decode_read(handle), held: exports.decode_held(handle), message: message() });
            return;
          } else {
            say({ type: "failed", message: message() });
            return;
          }
        }
      } catch (error) {
        if (!(error instanceof WebAssembly.RuntimeError)) {
          failed("failed", String(error && error.message ? error.message : error));
          return;
        }
        // A trap: the memory is not to be trusted. The page ends every worker.
        handle = -1;
        post({ kind: "crashed", message: reason(error) });
      } finally {
        streams.delete(id);
        if (handle >= 0) {
          exports.decode_close(handle);
        }
      }
    };
    const streaming = {
      decodeStart: (call) => {
        decodeRun(call);
      },
      decodeTaken: ({ stream }) => {
        const state = streams.get(stream);
        if (state) {
          state.waiting -= state.sizes.shift() ?? 0;
          state.wake?.();
        }
      },
      decodeBytes: ({ stream, bytes }) => {
        const state = streams.get(stream);
        if (state) {
          if (bytes) {
            state.bytes = bytes;
          } else {
            state.stopped = true;
          }
          state.wake?.();
        }
      },
      decodeStop: ({ stream }) => {
        const state = streams.get(stream);
        if (state) {
          state.stopped = true;
          state.wake?.();
        }
      },
    };
    const calls = {
      // Room for the page to write an input into the shared memory itself.
      alloc: ({ length }) => ({ pointer: exports.alloc(length) >>> 0 }),
      // `input` is the bytes themselves (the unthreaded modules, by
      // message), or `inputPointer` says where the page wrote them.
      convert: ({ input, inputPointer, inputLength, from, to, options }) => {
        const fromBytes = new TextEncoder().encode(from);
        const toBytes = new TextEncoder().encode(to);
        const optionBytes = new TextEncoder().encode(options);
        const fromPointer = place(fromBytes);
        const toPointer = place(toBytes);
        const optionsPointer = place(optionBytes);
        const length = input ? input.length : inputLength;
        const pointer = input ? place(input) : inputPointer;
        const code = exports.convert_with(
          fromPointer, fromBytes.length, toPointer, toBytes.length, pointer, length, optionsPointer, optionBytes.length,
        );
        exports.dealloc(optionsPointer, optionBytes.length);
        exports.dealloc(pointer, length);
        exports.dealloc(toPointer, toBytes.length);
        exports.dealloc(fromPointer, fromBytes.length);
        return result(code);
      },
      // Pixels in hand (encodeRGBA, encodeRGB), given as `convert`'s input is.
      encode: ({ input, inputPointer, inputLength, width, height, channels, to, options }) => {
        const toBytes = new TextEncoder().encode(to);
        const optionBytes = new TextEncoder().encode(options);
        const toPointer = place(toBytes);
        const optionsPointer = place(optionBytes);
        const length = input ? input.length : inputLength;
        const pointer = input ? place(input) : inputPointer;
        const code = exports.encode_pixels(
          width, height, channels, pointer, length, toPointer, toBytes.length, optionsPointer, optionBytes.length,
        );
        exports.dealloc(optionsPointer, optionBytes.length);
        exports.dealloc(pointer, length);
        exports.dealloc(toPointer, toBytes.length);
        return result(code);
      },
      // Samples in hand (encodeAudio), given as `convert`'s input is.
      // `form` is how the samples lie (`samplesOf`'s `kind`: 0, 1 or 2).
      encodeAudio: ({ input, inputPointer, inputLength, sampleRate, channels, form, to, options }) => {
        const toBytes = new TextEncoder().encode(to);
        const optionBytes = new TextEncoder().encode(options);
        const toPointer = place(toBytes);
        const optionsPointer = place(optionBytes);
        const length = input ? input.length : inputLength;
        const pointer = input ? place(input) : inputPointer;
        const code = exports.encode_audio(
          sampleRate, channels, form, pointer, length, toPointer, toBytes.length, optionsPointer, optionBytes.length,
        );
        exports.dealloc(optionsPointer, optionBytes.length);
        exports.dealloc(pointer, length);
        exports.dealloc(toPointer, toBytes.length);
        return result(code);
      },
      addFont: ({ bytes, face }) => {
        // The module takes the buffer over, whether it keeps the font or not.
        const code = exports.add_font(place(bytes), bytes.length, face);
        return { code, message: message() };
      },
      fonts: () => {
        exports.fonts();
        return { message: message() };
      },
      clearFonts: () => {
        exports.clear_fonts();
        return {};
      },
      uncovered: ({ bytes }) => {
        const pointer = place(bytes);
        exports.uncovered(pointer, bytes.length);
        exports.dealloc(pointer, bytes.length);
        return { message: message() };
      },
      // An image's size and orientation (probeImage), the bytes by message.
      probeImage: ({ bytes, from }) => {
        const fromBytes = new TextEncoder().encode(from);
        const fromPointer = place(fromBytes);
        const pointer = place(bytes);
        const code = exports.probe_image(fromPointer, fromBytes.length, pointer, bytes.length);
        exports.dealloc(pointer, bytes.length);
        exports.dealloc(fromPointer, fromBytes.length);
        return { code, message: message() };
      },
      formats: () => {
        exports.formats();
        return { message: message() };
      },
      paths: () => {
        exports.paths();
        return { message: message() };
      },
      // The push muxer and the planned copy (`sublime-media.js` on the
      // page): the module's media exports, a call a message.
      planBegin: ({ length }) => {
        exports.file_begin(length);
        return {};
      },
      planEnd: () => {
        exports.file_end();
        return {};
      },
      planFeed: ({ offset, bytes }) => {
        // The module takes the buffer over.
        const code = exports.file_feed(offset, place(bytes), bytes.length);
        return { code, message: code ? message() : "" };
      },
      planInfo: () => {
        const code = exports.file_info();
        return { code, message: message(), aux: text(exports.aux_ptr(), exports.aux_len()) };
      },
      planRun: ({ from, to, options }) => {
        const parts = [from, to, options].map((part) => new TextEncoder().encode(part));
        const pointers = parts.map(place);
        const code = exports.file_plan(
          pointers[0], parts[0].length, pointers[1], parts[1].length, pointers[2], parts[2].length,
        );
        parts.forEach((part, index) => exports.dealloc(pointers[index], part.length));
        return {
          code,
          message: message(),
          aux: text(exports.aux_ptr(), exports.aux_len()),
          bytes: code === 5 ? new Uint8Array(0) : copy(exports.output_ptr(), exports.output_len()),
          warnings: text(exports.warnings_ptr(), exports.warnings_len()),
          report: text(exports.report_ptr(), exports.report_len()),
        };
      },
      planStream: ({ from, to, options, keep, least }) => {
        const parts = [from, to, options].map((part) => new TextEncoder().encode(part));
        const pointers = parts.map(place);
        const code = exports.file_stream(
          pointers[0], parts[0].length, pointers[1], parts[1].length, pointers[2], parts[2].length, keep, least,
        );
        parts.forEach((part, index) => exports.dealloc(pointers[index], part.length));
        return {
          code,
          message: message(),
          aux: text(exports.aux_ptr(), exports.aux_len()),
          bytes: copy(exports.output_ptr(), exports.output_len()),
          warnings: text(exports.warnings_ptr(), exports.warnings_len()),
          report: text(exports.report_ptr(), exports.report_len()),
        };
      },
      // A file opened for its packets (`Demuxer` in `sublime-media.js`).
      demuxOpen: ({ length }) => {
        const handle = exports.demux_open(length);
        return { handle, message: handle < 0 ? message() : "" };
      },
      demuxFeed: ({ handle, offset, bytes }) => {
        // The module takes the buffer over.
        const code = exports.demux_feed(handle, offset, place(bytes), bytes.length);
        return { code, message: code ? message() : "" };
      },
      demuxAdvance: ({ handle }) => {
        const code = exports.demux_advance(handle);
        return { code, message: message(), aux: code === 5 ? text(exports.aux_ptr(), exports.aux_len()) : "" };
      },
      demuxVerify: ({ handle, track, level }) => {
        const code = exports.demux_verify(handle, track, level);
        return { code, message: message(), aux: code === 5 ? text(exports.aux_ptr(), exports.aux_len()) : "" };
      },
      demuxIndex: ({ handle, track }) => {
        const code = exports.demux_index(handle, track);
        return { code, message: message(), bytes: code ? new Uint8Array(0) : copy(exports.output_ptr(), exports.output_len()) };
      },
      demuxRanges: ({ handle, track, first, count }) => {
        const found = exports.demux_ranges(handle, track, first, count) >>> 0;
        return { bytes: copy(exports.output_ptr(), found * 12) };
      },
      demuxScan: ({ handle, track, samples }) => {
        const code = exports.demux_scan(handle, track, samples);
        return { code, message: message(), aux: code === 5 ? text(exports.aux_ptr(), exports.aux_len()) : "" };
      },
      demuxFetch: ({ handle, track, first, count, ticks }) => {
        const code = ticks === undefined
          ? exports.demux_fetch(handle, track, first, count)
          : exports.demux_fetch_from(handle, track, ticks, count);
        return {
          code,
          message: message(),
          aux: code === 5 ? text(exports.aux_ptr(), exports.aux_len()) : "",
          bytes: code ? new Uint8Array(0) : copy(exports.output_ptr(), exports.output_len()),
        };
      },
      demuxCues: ({ handle, track }) => {
        const found = exports.demux_cues(handle, track) >>> 0;
        return { bytes: copy(exports.output_ptr(), found * 8) };
      },
      demuxClose: ({ handle }) => {
        exports.demux_close(handle);
        return {};
      },
      muxOpen: ({ options }) => {
        const bytes = new TextEncoder().encode(options);
        const pointer = place(bytes);
        const handle = exports.mux_open(pointer, bytes.length);
        exports.dealloc(pointer, bytes.length);
        return { handle, message: handle < 0 ? message() : "" };
      },
      muxTrack: ({ handle, options, description }) => {
        const bytes = new TextEncoder().encode(options);
        const pointer = place(bytes);
        const descriptionPointer = place(description);
        const track = exports.mux_track(handle, pointer, bytes.length, descriptionPointer, description.length);
        exports.dealloc(descriptionPointer, description.length);
        exports.dealloc(pointer, bytes.length);
        return { track, message: track < 0 ? message() : "" };
      },
      muxDescription: ({ handle, track, options, description }) => {
        const bytes = new TextEncoder().encode(options);
        const pointer = place(bytes);
        const descriptionPointer = place(description);
        const number = exports.mux_description(handle, track, pointer, bytes.length, descriptionPointer, description.length);
        exports.dealloc(descriptionPointer, description.length);
        exports.dealloc(pointer, bytes.length);
        return { number, message: number < 0 ? message() : "" };
      },
      muxSubtitles: ({ handle, options }) => {
        const given = new TextEncoder().encode(options);
        const pointer = place(given);
        const track = exports.mux_subtitles(handle, pointer, given.length);
        exports.dealloc(pointer, given.length);
        return { track, message: track < 0 ? message() : "" };
      },
      muxCues: ({ handle, track, bytes }) => {
        const pointer = place(bytes);
        const code = exports.mux_cues(handle, track, pointer, bytes.length);
        exports.dealloc(pointer, bytes.length);
        return { code, message: code ? message() : "" };
      },
      demuxText: ({ handle, track, bytes }) => {
        const pointer = place(bytes);
        const code = exports.demux_text(handle, track, pointer, bytes.length);
        exports.dealloc(pointer, bytes.length);
        return { code, message: code ? message() : "", bytes: code ? null : copy(exports.output_ptr(), exports.output_len()) };
      },
      muxCover: ({ handle, bytes }) => {
        const pointer = place(bytes);
        const code = exports.mux_cover(handle, pointer, bytes.length);
        exports.dealloc(pointer, bytes.length);
        return { code, message: code ? message() : "" };
      },
      videoConfig: ({ codec, bytes }) => ({ code: paired("video_config", codec, bytes), message: message() }),
      videoDescription: ({ codec, bytes }) => {
        const code = paired("video_description", codec, bytes);
        return { code, message: code ? message() : "", bytes: code ? null : copy(exports.output_ptr(), exports.output_len()) };
      },
      // Many chunks a message: their times, and their bytes only where
      // the module needs them. What the module wrote for each comes back
      // end to end, with each one's length.
      muxChunks: ({ handle, chunks }) => {
        const lengths = [];
        const pieces = [];
        let code = 0;
        let said = "";
        for (const chunk of chunks) {
          if (chunk.use !== undefined) {
            code = exports.mux_use(handle, chunk.track, chunk.use);
            if (code !== 0) {
              said = message();
              break;
            }
          }
          const pointer = chunk.data ? place(chunk.data) : 0;
          const length = chunk.data ? chunk.data.length : 0;
          code = exports.mux_chunk(
            handle, chunk.track, pointer, length, chunk.size, chunk.timestamp, chunk.decode, chunk.duration, chunk.key,
          );
          if (chunk.data) {
            exports.dealloc(pointer, length);
          }
          const produced = exports.output_len() >>> 0;
          lengths.push(produced);
          if (produced) {
            pieces.push(copy(exports.output_ptr(), produced));
          }
          if (code !== 0) {
            said = message();
            break;
          }
        }
        const bytes = new Uint8Array(lengths.reduce((sum, length) => sum + length, 0));
        let at = 0;
        for (const piece of pieces) {
          bytes.set(piece, at);
          at += piece.length;
        }
        return { code, message: said, lengths, bytes };
      },
      muxFinish: ({ handle }) => {
        const code = exports.mux_finish(handle);
        return {
          code,
          message: code ? message() : "",
          aux: text(exports.aux_ptr(), exports.aux_len()),
          bytes: copy(exports.output_ptr(), exports.output_len()),
          warnings: text(exports.warnings_ptr(), exports.warnings_len()),
        };
      },
      muxClose: ({ handle }) => {
        exports.mux_close(handle);
        return {};
      },
      muxPadding: ({ handle, track, padding }) => {
        const code = exports.mux_padding(handle, track, padding);
        return { code, message: code ? message() : "" };
      },
      // The streaming AAC encoder (`createAudioEncoder`): packets come
      // back behind their lengths, as the module writes them.
      aacOpen: ({ sampleRate, channels, options }) => {
        const bytes = new TextEncoder().encode(options);
        const pointer = place(bytes);
        const handle = exports.aac_open(sampleRate, channels, pointer, bytes.length);
        exports.dealloc(pointer, bytes.length);
        return {
          handle,
          message: message(),
          config: handle < 0 ? null : copy(exports.output_ptr(), exports.output_len()),
        };
      },
      aacEncode: ({ handle, bytes, frames }) => {
        const pointer = place(bytes);
        const code = exports.aac_encode(handle, pointer, bytes.length, frames);
        exports.dealloc(pointer, bytes.length);
        return { code, message: code ? message() : "", bytes: copy(exports.output_ptr(), exports.output_len()) };
      },
      aacFinish: ({ handle }) => {
        const code = exports.aac_finish(handle);
        return { code, message: message(), bytes: copy(exports.output_ptr(), exports.output_len()) };
      },
      aacClose: ({ handle }) => {
        exports.aac_close(handle);
        return {};
      },
      // A picture held and traced (`openTracer`, `sublime-trace.js`).
      traceOpen: ({ bytes, from }) => {
        const name = new TextEncoder().encode(from);
        const namePointer = place(name);
        const pointer = place(bytes);
        const handle = exports.trace_open(namePointer, name.length, pointer, bytes.length);
        exports.dealloc(pointer, bytes.length);
        exports.dealloc(namePointer, name.length);
        return {
          handle,
          message: message(),
          warnings: text(exports.warnings_ptr(), exports.warnings_len()),
          report: text(exports.report_ptr(), exports.report_len()),
        };
      },
      traceOpenPixels: ({ bytes, width, height, channels }) => {
        const pointer = place(bytes);
        const handle = exports.trace_open_pixels(width, height, channels, pointer, bytes.length);
        exports.dealloc(pointer, bytes.length);
        return { handle, message: message(), warnings: "", report: "" };
      },
      traceBegin: ({ handle, options }) => {
        const bytes = new TextEncoder().encode(options);
        const pointer = place(bytes);
        const code = exports.trace_begin(handle, pointer, bytes.length);
        exports.dealloc(pointer, bytes.length);
        return { code, message: message() };
      },
      traceStep: ({ handle }) => {
        const code = exports.trace_step(handle);
        if (code === 5) {
          return { code };
        }
        return {
          code,
          message: message(),
          warnings: text(exports.warnings_ptr(), exports.warnings_len()),
          bytes: copy(exports.output_ptr(), exports.output_len()),
        };
      },
      traceClose: ({ handle }) => {
        exports.trace_close(handle);
        return {};
      },
      // Animations by frames (`sublime-animation.js` on the page).
      animOpen: ({ bytes, maxPixels }) => {
        // The module takes the buffer over.
        const handle = exports.anim_open(place(bytes), bytes.length, maxPixels);
        return { handle, message: message() };
      },
      animNext: ({ handle }) => {
        const code = exports.anim_next(handle);
        return { code, message: message(), bytes: copy(exports.output_ptr(), exports.output_len()) };
      },
      animRewind: ({ handle }) => {
        const code = exports.anim_rewind(handle);
        return { code, message: message() };
      },
      animClose: ({ handle }) => {
        exports.anim_close(handle);
        return {};
      },
      framesOpen: ({ settings }) => {
        const formatBytes = new TextEncoder().encode(settings.format);
        const optionBytes = new TextEncoder().encode(settings.options);
        const formatPointer = place(formatBytes);
        const optionsPointer = place(optionBytes);
        const palettePointer = place(settings.palette);
        const handle = exports.frames_open(
          settings.width, settings.height, settings.plays, settings.frames, settings.flags, settings.colors, settings.lossy,
          formatPointer, formatBytes.length, optionsPointer, optionBytes.length, palettePointer, settings.palette.length,
        );
        exports.dealloc(palettePointer, settings.palette.length);
        exports.dealloc(optionsPointer, optionBytes.length);
        exports.dealloc(formatPointer, formatBytes.length);
        return { handle, message: message() };
      },
      framesObserve: ({ handle, bytes }) => {
        const pointer = place(bytes);
        const code = exports.frames_observe(handle, pointer, bytes.length);
        exports.dealloc(pointer, bytes.length);
        return { code, message: message() };
      },
      framesAdd: ({ handle, bytes, fraction, changed }) => {
        const pointer = place(bytes);
        const code = exports.frames_add(
          handle, pointer, bytes.length, fraction[0], fraction[1], changed.x, changed.y, changed.width, changed.height,
        );
        exports.dealloc(pointer, bytes.length);
        return { code, message: message(), bytes: copy(exports.output_ptr(), exports.output_len()) };
      },
      framesFinish: ({ handle }) => {
        const code = exports.frames_finish(handle);
        return { code, message: message(), bytes: copy(exports.output_ptr(), exports.output_len()) };
      },
      framesClose: ({ handle }) => {
        exports.frames_close(handle);
        return {};
      },
      // A PDF kept open to draw pages from (`sublime-pdf.js` on the page),
      // a drawing a step a message.
      pdfOpen: ({ input }) => {
        // The module takes the buffer over.
        const handle = exports.pdf_open(place(input), input.length);
        return { handle, code: handle < 0 ? 1 : 0, message: message() };
      },
      pdfDraw: ({ handle, page, options }) => {
        const bytes = new TextEncoder().encode(options);
        const pointer = place(bytes);
        const drawing = exports.pdf_draw(handle, page, pointer, bytes.length);
        exports.dealloc(pointer, bytes.length);
        return { handle: drawing, code: drawing < 0 ? 1 : 0, message: message() };
      },
      pdfStep: ({ handle }) => {
        const code = exports.pdf_step(handle);
        return {
          code: code === 1 ? 1 : 0,
          more: code === 2,
          message: code === 2 ? "" : message(),
          bytes: code === 0 ? copy(exports.output_ptr(), exports.output_len()) : new Uint8Array(0),
        };
      },
      pdfStop: ({ handle }) => {
        exports.pdf_stop(handle);
        return {};
      },
      pdfClose: ({ handle }) => {
        exports.pdf_close(handle);
        return {};
      },
      // For the tests: a real trap, on a thread (which this call then waits
      // for, as a conversion waits for its threads) or here.
      crash: ({ where }) => {
        if (where === "thread") {
          // A thread started on nothing: it calls a null function.
          given.wasi["thread-spawn"](0);
          Atomics.wait(new Int32Array(controlBuffer), 5, 0);
        }
        // An input far outside the memory.
        const from = place(new TextEncoder().encode("csv"));
        const to = place(new TextEncoder().encode("json"));
        exports.convert_with(from, 3, to, 4, 0xfffffff0, 64, 0, 0);
        return {};
      },
      // For the tests: threads asking for memory while it grows.
      stressMemory: ({ threads, rounds }) => {
        if (!exports.stress_memory) {
          throw new Error("this module has no stress_memory (the full threaded module has)");
        }
        return { set: exports.stress_memory(threads, rounds) };
      },
      // How many pool workers were busy at once at most, for sizing the pool.
      peak: () => ({ peak: shared ? Atomics.load(new Int32Array(controlBuffer), 2) : 0 }),
    };
    WebAssembly.instantiate(module, given).then((instance) => {
      exports = instance.exports;
      if (shared) {
        // The C library's start (a "reactor": no main), then the thread count.
        exports._initialize();
        exports.set_threads(threads);
      }
      listen((call) => {
        if (Object.hasOwn(streaming, call.kind)) {
          // A decoding's messages: no answer, the stream says what it says.
          streaming[call.kind](call);
          return;
        }
        let answer;
        // A call that asked for its progress has it posted as it goes.
        progressHook = call.progress ? (fraction) => post({ kind: "progress", id: call.id, fraction }) : null;
        try {
          answer = calls[call.kind](call);
        } catch (error) {
          post({ kind: "crashed", id: call.id, message: reason(error) });
          return;
        } finally {
          progressHook = null;
        }
        answer.kind = "done";
        answer.id = call.id;
        post(answer, answer.bytes && answer.bytes.length ? [answer.bytes.buffer] : []);
      });
      post({ kind: "ready" });
    }, (error) => post({ kind: "crashed", message: `the module could not start: ${reason(error)}` }));
  }

  function start(post, listen) {
    let started = false;
    listen((first) => {
      if (started) {
        return;
      }
      started = true;
      if (first.role === "pool") {
        pool(post, first);
      } else {
        converter(post, listen, first);
      }
    });
  }

  if (typeof importScripts === "function" || (typeof self !== "undefined" && typeof self.postMessage === "function")) {
    // A browser's worker. Later listeners replace the first.
    start(
      (message, transfer) => self.postMessage(message, transfer || []),
      (handler) => {
        self.onmessage = (event) => handler(event.data);
      },
    );
  } else {
    // node: the same messages over worker_threads. The name is put together
    // here so that a bundler does not go looking for the module.
    import(["node", "worker_threads"].join(":")).then(({ parentPort }) => {
      let handle = null;
      parentPort.on("message", (data) => handle && handle(data));
      start(
        (message, transfer) => parentPort.postMessage(message, transfer || []),
        (handler) => {
          handle = handler;
        },
      );
    });
  }
})();
