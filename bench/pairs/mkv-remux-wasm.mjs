// Times one copy of a large media file in a module under node, for
// DOCS/benchmarks/mkv-remux-wasm.md (by hand; `mkv-remux-wasm.sh` runs the
// table). One copy a
// process, so that the memory printed is that copy's:
//   node bench/pairs/mkv-remux-wasm.mjs <module.wasm> <how> <file> <from> <to> [out]
// `how` is `remux` (the file stays on disk behind `read`; a first pass
// measures, `writeTo` writes), `blob` (the file as a `Blob` on disk; the
// copy is a `Blob` of pieces, then read out) or `convert` (the file whole
// in the module's memory, as before). The new file goes to `out` when one
// is named. Prints one line of JSON: milliseconds, the bytes read, the
// module's memory at the end and the process's largest resident size seen.
import { closeSync, openAsBlob, openSync, readFileSync, readSync, statSync, writeSync } from "node:fs";
import { Sublime } from "../../wasm/sublime.js";

const [modulePath, how, path, from, to, outPath] = process.argv.slice(2);
const sublime = await Sublime.load(new Uint8Array(readFileSync(modulePath)));
const size = statSync(path).size;
const out = outPath ? openSync(outPath, "w") : null;
let resident = process.memoryUsage().rss;
const baseline = resident;
const look = () => {
  resident = Math.max(resident, process.memoryUsage().rss);
};
const write = (bytes, position) => {
  if (out !== null) {
    writeSync(out, bytes, 0, bytes.length, position);
  }
  look();
};
const result = { how, file: path.split("/").pop(), to, megabytes: Number((size / (1 << 20)).toFixed(1)) };
const started = performance.now();
if (how === "convert") {
  const input = new Uint8Array(readFileSync(path));
  const read = performance.now();
  look();
  const converted = sublime.convert(input, from, to, {}, { copy: false });
  look();
  const done = performance.now();
  write(converted.bytes, 0);
  Object.assign(result, {
    status: converted.status,
    message: converted.status === "failed" ? converted.message : undefined,
    output: converted.bytes.length,
    readMs: Math.round(read - started),
    convertMs: Math.round(done - read),
    writeMs: Math.round(performance.now() - done),
    readBytes: size,
  });
} else if (how === "blob") {
  const copied = await sublime.remux(await openAsBlob(path), from, to);
  const made = performance.now();
  look();
  let position = 0;
  if (copied.blob) {
    for await (const chunk of copied.blob.stream()) {
      write(chunk, position);
      position += chunk.length;
    }
  }
  Object.assign(result, {
    status: copied.status,
    output: copied.size,
    scanMs: Math.round(made - started),
    writeMs: Math.round(performance.now() - made),
    readBytes: copied.read,
    heldBytes: copied.held,
    slices: copied.ranges,
    sliceBytes: copied.rangeBytes,
  });
} else {
  const descriptor = openSync(path, "r");
  let readBytes = 0;
  let reads = 0;
  const source = {
    size,
    read(offset, length) {
      const bytes = new Uint8Array(length);
      let done = 0;
      while (done < length) {
        const count = readSync(descriptor, bytes, done, length - done, offset + done);
        if (count === 0) {
          break;
        }
        done += count;
      }
      readBytes += done;
      reads += 1;
      return bytes.subarray(0, done);
    },
  };
  const copied = await sublime.remux(source, from, to);
  const scanned = performance.now();
  look();
  const afterScan = { readBytes, reads, module: sublime.exports.memory.buffer.byteLength };
  await copied.writeTo(write);
  closeSync(descriptor);
  Object.assign(result, {
    status: copied.status,
    output: copied.size,
    scanMs: Math.round(scanned - started),
    writeMs: Math.round(performance.now() - scanned),
    scanReadBytes: afterScan.readBytes,
    scanReads: afterScan.reads,
    moduleAfterScan: afterScan.module,
    readBytes,
    reads,
    heldBytes: copied.held,
  });
}
look();
if (out !== null) {
  closeSync(out);
}
Object.assign(result, {
  totalMs: Math.round(performance.now() - started),
  moduleMemory: sublime.exports.memory.buffer.byteLength,
  residentAtStart: baseline,
  residentPeak: resident,
});
console.log(JSON.stringify(result));
