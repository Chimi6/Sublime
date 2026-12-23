// PDF pages drawn through the loaders (`openPdf`): sizes, pixels against
// `convert`'s, several drawings at once, an abandoned one, errors, and a
// closed file.
//
//   node wasm/pdf.mjs <module>            the plain loader
//   node wasm/pdf.mjs <module> threads    the threaded one
import { readFileSync } from "node:fs";
import { Sublime } from "./sublime.js";
import { SublimeThreads } from "./sublime-threads.js";

const [modulePath, mode = "plain"] = process.argv.slice(2);
const bytes = readFileSync(modulePath);
const sublime = mode === "threads"
  ? await SublimeThreads.load(bytes, { threads: 2, fallback: false })
  : await Sublime.load(bytes);

const failures = [];
const check = (condition, what) => {
  if (!condition) failures.push(what);
};
/** What a promise is refused with, or null. */
const refusal = async (promise) => {
  try {
    await promise;
    return null;
  } catch (error) {
    return error;
  }
};

/** A PDF of pages, each a size and its content. */
function pdf(pages) {
  const bodies = ["<</Type/Catalog/Pages 2 0 R>>", ""];
  const kids = [];
  for (const { width, height, content } of pages) {
    kids.push(`${bodies.length + 1} 0 R`);
    bodies.push(`<</Type/Page/Parent 2 0 R/MediaBox[0 0 ${width} ${height}]/Contents ${bodies.length + 2} 0 R/Resources<</Font<</F<</Type/Font/Subtype/Type1/BaseFont/Times-Roman>>>>>>>>`);
    bodies.push(`<</Length ${content.length}>>stream\n${content}\nendstream`);
  }
  bodies[1] = `<</Type/Pages/Kids[${kids.join(" ")}]/Count ${pages.length}>>`;
  let text = "%PDF-1.7\n";
  const places = bodies.map((body, index) => {
    const place = text.length;
    text += `${index + 1} 0 obj\n${body}\nendobj\n`;
    return place;
  });
  const start = text.length;
  text += `xref\n0 ${bodies.length + 1}\n0000000000 65535 f \n`;
  text += places.map((place) => `${String(place).padStart(10, "0")} 00000 n \n`).join("");
  text += `trailer\n<</Size ${bodies.length + 1}/Root 1 0 R>>\nstartxref\n${start}\n%%EOF\n`;
  return new TextEncoder().encode(text);
}

const file = pdf([
  { width: 100, height: 50, content: "1 0 0 rg 0 0 50 50 re f BT /F 20 Tf 0 g 55 20 Td (Hi) Tj ET" },
  { width: 200, height: 200, content: "0 0 1 rg 0 0 200 200 re f" },
]);

const open = await sublime.openPdf(file);
check(open.pageCount === 2, `pages: ${open.pageCount}`);
check(JSON.stringify(open.pageSize(1)) === '{"width":100,"height":50}', `size: ${JSON.stringify(open.pageSize(1))}`);

const page = await open.render(1, { width: 200 });
check(page.width === 200 && page.height === 100, `at 200 wide: ${page.width}x${page.height}`);
check(page.data instanceof Uint8ClampedArray && page.data.length === 200 * 100 * 4, "RGBA of the size it says");
check(page.data.buffer.byteLength === page.data.length, "pixels that are the caller's own");
check(page.losses.length === 0, `losses: ${page.losses}`);
const at = (drawn, x, y) => [...drawn.data.subarray((y * drawn.width + x) * 4, (y * drawn.width + x) * 4 + 4)].join();
check(at(page, 10, 10) === "255,0,0,255", `red on the left: ${at(page, 10, 10)}`);
check(at(page, 195, 5) === "255,255,255,255", `paper on the right: ${at(page, 195, 5)}`);
let ink = 0;
for (let x = 110; x < 160; x += 1) for (let y = 20; y < 70; y += 1) ink += page.data[(y * 200 + x) * 4] < 128 ? 1 : 0;
check(ink > 50, `letters are set: ${ink}`);

// The same pixels as a conversion's.
const converted = await sublime.convert(file, "pdf", "ppm", { page: 1, width: 200 });
const rows = converted.bytes.subarray(converted.bytes.length - 200 * 100 * 3);
check(rows.every((value, index) => value === page.data[Math.floor(index / 3) * 4 + (index % 3)]), "convert gives the same pixels");
const all = await sublime.convert(file, "pdf", "png", { pages: "all", dpi: 72 });
check(all.parts === 2, `every page a file: ${all.parts} ${all.message}`);

const scaled = await open.render(2, { scale: 1.5 });
check(scaled.width === 300 && at(scaled, 299, 299) === "0,0,255,255", `scale 1.5: ${scaled.width}`);
check((await open.render(2)).width === 417, "150 dots an inch when nothing is asked");

// Two at once, each whole.
const [first, second] = await Promise.all([open.render(1, { dpi: 720 }), open.render(2, { width: 1200 })]);
check(first.width === 1000 && at(first, 5, 5) === "255,0,0,255" && second.width === 1200 && at(second, 5, 5) === "0,0,255,255", "two drawings at once");

// One that is not wanted any more stops, long before it would be done.
const stale = new AbortController();
const began = Date.now();
const whole = await open.render(2, { width: 6000 });
const took = Date.now() - began;
const abandoned = refusal(open.render(2, { width: 6000, signal: stale.signal }));
setTimeout(() => stale.abort(), 1);
const since = Date.now();
const reason = await abandoned;
check(reason?.name === "AbortError", `an abandoned drawing rejects: ${reason}`);
check(whole.width === 6000 && Date.now() - since < Math.max(took / 2, 60), `and at once: ${Date.now() - since} ms of ${took}`);
const over = AbortSignal.abort();
check((await refusal(open.render(1, { signal: over })))?.name === "AbortError", "one abandoned before it starts");
check((await open.render(1, { width: 100 })).width === 100, "and the next is drawn");

check((await refusal(open.render(3)))?.message.includes("no page 3"), "a page that is not there");
check((await refusal(open.render(1, { quality: 3 })))?.message.includes("quality"), "an option that means nothing");
check((await refusal(open.render(1, { scale: 1, width: 5 }))) !== null, "two sizes at once");
check((await refusal(sublime.openPdf(new Uint8Array(100)))) !== null, "what is not a PDF");
const asks = await refusal(sublime.openPdf(readFileSync(new URL("../tests/fixtures/pdf/render/crypt-password.pdf", import.meta.url))));
check(asks?.message.includes("password"), `one that asks for a password: ${asks}`);
await open.close();
check((await refusal(open.render(1)))?.message.includes("closed"), "a closed file");
await open.close();
// Handles are free again.
for (let turn = 0; turn < 80; turn += 1) {
  const again = await sublime.openPdf(file);
  await again.render(1, { width: 20 });
  await again.close();
}
if (mode === "threads") await sublime.close?.();
if (failures.length) {
  console.error(`pdf (${mode}): ${failures.length} failure(s)\n  ${failures.join("\n  ")}`);
  process.exit(1);
}
console.log(`pdf (${mode}): pages drawn, abandoned and closed; passed`);
process.exit(0);
