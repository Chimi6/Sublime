// The two builds of the module are one converter: whatever the small module
// writes, the fast one (opt-level 3, SIMD) must write byte for byte. Runs a
// conversion through every image codec and a few documents in both and
// compares the results. Run from the repository root:
//   node wasm/agree.mjs <sublime.wasm> <sublime-fast.wasm>
import { readFileSync } from "node:fs";
import { Sublime } from "./sublime.js";

const [smallPath, fastPath] = process.argv.slice(2);
const small = await Sublime.load(readFileSync(smallPath));
const fast = await Sublime.load(readFileSync(fastPath));
const failures = [];

const same = (name, bytes, from, to, options = {}) => {
  const one = small.convert(bytes, from, to, options);
  const other = fast.convert(bytes, from, to, options);
  const equal = one.status === other.status
    && one.bytes.length === other.bytes.length
    && one.bytes.every((byte, index) => byte === other.bytes[index]);
  if (!one.status.startsWith("converted")) {
    failures.push(`${name} ${from} -> ${to}: ${one.status} ${one.message}`);
  } else if (!equal) {
    failures.push(`${name} ${from} -> ${to}: the two modules differ (${one.bytes.length} and ${other.bytes.length} bytes)`);
  }
  return one.bytes;
};

const read = (path) => new Uint8Array(readFileSync(`tests/fixtures/${path}`));
const heic = read("heic/apple-photo.heic");
const png = same("apple-photo", heic, "heic", "png");
const jpeg = same("apple-photo", png, "png", "jpeg");
same("apple-photo", heic, "heic", "jpeg");
same("apple-photo", jpeg, "jpeg", "png");
same("apple-photo", jpeg, "jpeg", "webp");
same("apple-photo", png, "png", "webp", { effort: "fast" });
same("apple-photo", png, "png", "heic", { effort: "fast" });
same("apple-photo", png, "png", "heic", { quality: 80 });
same("apple-photo", png, "png", "tiff");
same("apple-photo", png, "png", "pdf");
same("apple-photo", png, "png", "webp");
same("apple-photo", jpeg, "jpeg", "png", { effort: "fast" });
// Pixels in hand, through each module's encodeRGBA.
const pam = same("apple-photo", png, "png", "pam");
const header = new TextDecoder().decode(pam.subarray(0, 100));
const [width, height, depth] = ["WIDTH", "HEIGHT", "DEPTH"].map((key) => Number(header.match(new RegExp(`${key} (\\d+)`))[1]));
const samples = pam.subarray(pam.length - width * height * depth);
const rgba = new Uint8ClampedArray(width * height * 4).fill(255);
for (let pixel = 0; pixel < width * height; pixel++) {
  rgba.set(samples.subarray(pixel * depth, pixel * depth + 3), pixel * 4);
}
for (const [to, options] of [["png", {}], ["png", { effort: "fast" }], ["jpeg", { quality: 85 }], ["webp", { effort: "fast" }]]) {
  const one = small.encodeRGBA(width, height, rgba, to, options);
  const other = fast.encodeRGBA(width, height, rgba, to, options);
  const equal = one.status === other.status && one.bytes.length === other.bytes.length
    && one.bytes.every((byte, index) => byte === other.bytes[index]);
  if (!one.status.startsWith("converted")) {
    failures.push(`encodeRGBA -> ${to}: ${one.status} ${one.message}`);
  } else if (!equal) {
    failures.push(`encodeRGBA -> ${to} ${JSON.stringify(options)}: the two modules differ`);
  }
}
const pages = read("pages/text-styles.pages");
same("text-styles", pages, "pages", "docx");
same("text-styles", pages, "pages", "markdown");
same("lists", read("pages/reference/lists.docx"), "docx", "epub");

if (failures.length) {
  console.error("the modules disagree:\n  " + failures.join("\n  "));
  process.exit(1);
}
console.log("the two modules agree");
