// The threaded module while its memory grows, many times over: the test of
// one bug. A thread that waited for the allocator while another thread grew
// the shared memory came out believing the memory's old size (V8 tells a
// thread of a growth when it next enters a function), and its first
// `memory.fill` or `memory.copy` into the new pages trapped: "memory access
// out of bounds", in about one conversion in twenty on five threads on a
// busy machine, one in three hundred on two.
//
// It needs a memory that is still growing, so every conversion here is the
// first on a new instance (a memory that has grown once does not grow again
// for the same picture), and other work beside it, so several instances
// convert at once. Before the fix (`seen` in the module's allocator) this
// failed in every one of 34 runs (24 threads, and pinned to 4 and to 2); see
// DOCS/benchmarks/wasm.md. Run from the repository root:
//   node wasm/threads-stress.mjs <sublime-threads.wasm> [conversions] [at once] [threads] [instances]
//
// Then the same bug where the C library's allocator met it: `calloc` and
// `realloc` clear or copy a block themselves, inside, after waiting for
// their lock and before the module's allocator could bring the thread up
// to date, so the module no longer lets them (1.6.0). `stressMemory` has
// eight threads ask for cleared blocks and grow vectors while the memory
// grows, on `instances` new instances (60), six at once. Before that fix
// it crashed on 15 of 60 instances (and 2 to 8 in 60 on a quieter
// machine), inside `calloc`, as the HEIC conversions above did once in
// a few thousand; see DOCS/benchmarks/wasm.md.
import { readFileSync } from "node:fs";
import { SublimeThreads } from "./sublime-threads.js";

const [path, conversionsText = "200", atOnceText = "8", threadsText = "5", instancesText = "60"] = process.argv.slice(2);
const conversions = Number(conversionsText);
const atOnce = Number(atOnceText);
const threads = Number(threadsText);
const module = readFileSync(path);
const heic = new Uint8Array(readFileSync("tests/fixtures/heic/apple-photo.heic"));

let started = 0;
let expected = null;
const failures = [];
const one = async () => {
  while (started < conversions && failures.length < 5) {
    started += 1;
    const sublime = await SublimeThreads.load(module, { threads });
    // To PNG and to JPEG by turns: two writers' worth of threads beside the decoder's.
    const to = started % 2 ? "png" : "jpeg";
    const result = await sublime.convert(heic, "heic", to);
    sublime.close();
    if (result.crashed || !result.status.startsWith("converted")) {
      failures.push(`heic -> ${to}: ${result.status} ${result.message}`);
    } else if (to === "png") {
      // The same picture every time, whatever the threads did.
      expected ??= result.bytes;
      if (result.bytes.length !== expected.length || !result.bytes.every((byte, index) => byte === expected[index])) {
        failures.push(`heic -> png: ${result.bytes.length} bytes that are not the first run's ${expected.length}`);
      }
    }
  }
};
await Promise.all(Array.from({ length: atOnce }, one));

const instances = Number(instancesText);
let stressed = 0;
const stress = async () => {
  while (stressed < instances && failures.length < 5) {
    stressed += 1;
    const sublime = await SublimeThreads.load(module, { threads: 8 });
    const result = await sublime.stressMemory(8, 256);
    sublime.close();
    if (result.crashed) {
      failures.push(`stressMemory on instance ${stressed}: ${result.message}`);
    } else if (result.set !== 0) {
      failures.push(`stressMemory on instance ${stressed}: ${result.set} bytes set in cleared blocks`);
    }
  }
};
await Promise.all(Array.from({ length: 6 }, stress));

if (failures.length) {
  console.error(`threads stress: failed after ${started} conversions and ${stressed} stressed instances\n  ` + failures.join("\n  "));
  process.exit(1);
}
console.log(`threads stress: ${conversions} first conversions on new instances, ${atOnce} at once on ${threads} threads each, and the allocator stressed on ${instances} more; none crashed`);
