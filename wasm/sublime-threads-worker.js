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

  /**
   * The imports of the threaded module: the fourteen functions the Rust
   * standard library and its C library ask of a WASI host, and the memory.
   * Nothing here reaches a file, the network, or the page.
   */
  function imports(memory, control, slots, post) {
    // A view for the `length` bytes at `pointer`, and those bytes.
    const view = (pointer, length) => new DataView(reaching(memory, (pointer >>> 0) + length));
    const bytes = (pointer, length) => new Uint8Array(reaching(memory, (pointer >>> 0) + (length >>> 0)), pointer >>> 0, length >>> 0);
    const encoded = ENVIRONMENT.map((entry) => new TextEncoder().encode(`${entry}\0`));
    return {
      env: { memory },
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
    const given = shared ? imports(memory, new Int32Array(controlBuffer), slots, post) : {};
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
      // Many chunks a message: their times, and their bytes only where
      // the module needs them. What the module wrote for each comes back
      // end to end, with each one's length.
      muxChunks: ({ handle, chunks }) => {
        const lengths = [];
        const pieces = [];
        let code = 0;
        let said = "";
        for (const chunk of chunks) {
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
      // Audio decoded a chunk at a time (`sublime-decode.js` on the page):
      // the module's decode exports, a call a message. A chunk's channels
      // come back end to end in one buffer, which is transferred.
      decodeOpen: ({ length, start, end, chunkFrames, probe }) => {
        const handle = exports.decode_open(length, start, end, chunkFrames, probe ? 1 : 0);
        return { handle, message: handle < 0 ? message() : "" };
      },
      decodeFeed: ({ handle, offset, bytes }) => {
        // The module takes the buffer over.
        const code = exports.decode_feed(handle, offset, place(bytes), bytes.length);
        return { code, message: code ? message() : "" };
      },
      decodeStep: ({ handle, count }) => {
        const code = exports.decode_advance(handle);
        if (code === 5) {
          return { code, need: { offset: exports.decode_need_offset(handle), length: exports.decode_need_length(handle) } };
        }
        if (code === 7) {
          const frames = exports.decode_chunk_frames(handle) >>> 0;
          const all = new Float32Array(frames * count);
          for (let channel = 0; channel < count; channel += 1) {
            const pointer = exports.decode_chunk_ptr(handle, channel) >>> 0;
            all.set(new Float32Array(buffer(pointer + frames * 4), pointer, frames), channel * frames);
          }
          return { code, at: exports.decode_chunk_at(handle), frames, bytes: new Uint8Array(all.buffer) };
        }
        if (code === 0) {
          return { code, read: exports.decode_read(handle), held: exports.decode_held(handle), message: message() };
        }
        return { code, message: message() };
      },
      decodeClose: ({ handle }) => {
        exports.decode_close(handle);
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
        let answer;
        try {
          answer = calls[call.kind](call);
        } catch (error) {
          post({ kind: "crashed", id: call.id, message: reason(error) });
          return;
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
