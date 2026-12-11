// The fast module's hand-written vector kernels must write what the scalar
// loops they replace write. `wasm/examples/simd_check.rs` is the library's
// own check (`sublime::simd::check`: every kernel beside its reference on
// pseudo-random rows of every length and on blocks over the codecs' ranges)
// built with the fast module's settings; this runs it. Run from the
// repository root:
//   node wasm/simd-check.mjs <simd_check.wasm>
import { readFileSync } from "node:fs";

// `sublime::simd::check::NAMES`, in its order.
const NAMES = [
  "ycbcr_to_rgb",
  "h2v2_fancy",
  "idct",
  "luma_row",
  "chroma_pair",
  "fdct_samples",
  "quantize",
];

const [path] = process.argv.slice(2);
const { instance } = await WebAssembly.instantiate(readFileSync(path), {});
const status = instance.exports.simd_check();
if (status === 2) {
  console.error("simd check: the module was built without SIMD, so it has no kernels to check");
  process.exit(1);
}
if (status !== 0) {
  const failed = NAMES[instance.exports.simd_check_failure()] ?? "a kernel this script does not know";
  console.error(`simd check: ${failed} does not write what its scalar loop writes`);
  process.exit(1);
}
console.log(`simd check: ${NAMES.length} kernels write what their scalar loops write`);
