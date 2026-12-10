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
const pages = read("pages/text-styles.pages");
same("text-styles", pages, "pages", "docx");
same("text-styles", pages, "pages", "markdown");
same("lists", read("pages/reference/lists.docx"), "docx", "epub");

// The fast module's JPEG codec runs hand-written vector kernels where the
// small one runs scalar loops (`src/simd`): a kernel takes a row in steps of
// eight or sixteen samples and leaves the rest to the loop, so every width
// around those steps goes through both, as noise, at a quality that halves
// the chroma (85) and one that does not (95), and back.
const noise = (width, height) => {
  const head = new TextEncoder().encode(`P6\n${width} ${height}\n255\n`);
  const image = new Uint8Array(head.length + width * height * 3);
  image.set(head);
  let seed = width * 7919 + height;
  for (let index = head.length; index < image.length; index++) {
    seed = (Math.imul(seed, 1103515245) + 12345) >>> 0;
    image[index] = seed >>> 16;
  }
  return image;
};
for (let width = 1; width <= 70; width++) {
  for (const height of [1, 2, 19]) {
    const image = noise(width, height);
    for (const quality of [85, 95]) {
      const name = `noise ${width}x${height} quality ${quality}`;
      const written = same(name, image, "ppm", "jpeg", { quality });
      same(name, written, "jpeg", "ppm");
    }
  }
}

if (failures.length) {
  console.error("the modules disagree:\n  " + failures.join("\n  "));
  process.exit(1);
}
console.log("the two modules agree");
