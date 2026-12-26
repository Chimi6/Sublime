// A picture traced into SVG (`convert` into "svg", `openTracer`), on the
// plain loader or the threaded one:
//   node wasm/trace.mjs <module.wasm> [threads]
// scripts/check-wasm.sh runs it on the three full modules and
// scripts/check-bundles.sh on the images-svg bundles.
import { readFileSync } from "node:fs";
import { Sublime } from "./sublime.js";
import { SublimeThreads } from "./sublime-threads.js";

const [path, loader] = process.argv.slice(2);
const isThreaded = loader === "threads";
const sublime = isThreaded ? await SublimeThreads.load(readFileSync(path)) : await Sublime.load(readFileSync(path));
let failures = 0;
const check = (condition, what) => {
  if (!condition) {
    failures += 1;
    console.error(`FAIL ${what}`);
  }
};
const text = (bytes) => new TextDecoder().decode(bytes);

// A thousand pixels square: a disc, a bar and a triangle on white, their
// edges as soft as a renderer's (sixteen samples a pixel).
const SIDE = 1000;
const inside = [
  [(x, y) => Math.hypot(x - 400, y - 420) < 300, [226, 60, 50]],
  [(x, y) => x > 520.4 && x < 900.7 && y > 600.2 && y < 700.6, [20, 80, 160]],
  [(x, y) => y > 120 && y < 520 && Math.abs(x - 760) < (y - 120) / 3, [250, 200, 40]],
];
const pixels = new Uint8ClampedArray(SIDE * SIDE * 4).fill(255);
for (let row = 0; row < SIDE; row += 1) {
  for (let column = 0; column < SIDE; column += 1) {
    const at = 4 * (row * SIDE + column);
    for (const [holds, color] of inside) {
      const corners = [0, 1].map((down) => [0, 1].map((across) => holds(column + across, row + down))).flat();
      let covered = corners.every(Boolean) ? 16 : 0;
      if (!covered && corners.some(Boolean)) {
        for (let sample = 0; sample < 16; sample += 1) {
          covered += holds(column + (sample % 4) / 4 + 0.125, row + Math.floor(sample / 4) / 4 + 0.125) ? 1 : 0;
        }
      }
      for (let channel = 0; covered && channel < 3; channel += 1) {
        pixels[at + channel] += (color[channel] - pixels[at + channel]) * covered / 16;
      }
    }
  }
}
const picture = { width: SIDE, height: SIDE, data: pixels };
const png = (await sublime.encodeRGBA(SIDE, SIDE, pixels, "png")).bytes;

const converted = await sublime.convert(png, "png", "svg");
check(converted.status === "converted-with-loss", `png -> svg: ${converted.status} ${converted.message}`);
check(converted.warnings.length === 0, `a logo is not warned of: ${converted.warnings}`);
check(/viewBox="0 0 1000 1000"/.test(text(converted.bytes)) && !text(converted.bytes).includes("<image"), "a view box and no picture");

const tracer = await sublime.openTracer(png, "png");
const first = await tracer.trace();
check(first.status === "converted-with-loss" && first.svg === text(converted.bytes), "trace() writes what convert does");
check(first.colors.length === 4 && first.width === SIDE && first.nodes > 4 && first.nodes < 60, `its facts: ${first.colors} ${first.nodes}`);
const options = { colors: 3, smoothing: 80, corners: 20, despeckle: 9 };
const asked = await tracer.trace(options);
check(asked.colors.length === 3, `colors: 3 gives ${asked.colors}`);
check(asked.svg === text((await sublime.convert(png, "png", "svg", options)).bytes), "the options are convert's");
const twoTone = await tracer.trace({ colors: "bw", threshold: 90 });
check(twoTone.colors.join() === "#ffffff,#000000", `bw: ${twoTone.colors}`);
const page = new Uint8ClampedArray(400 * 300 * 4).fill(255);
for (let at = 0, state = 1; at < 400 * 300; at += 1) {
  state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
  const [column, row] = [at % 400, Math.floor(at / 400)];
  const light = (column > 220 ? 0.5 : 1) * (1 + 0.05 * (state / 2 ** 32 - 0.5));
  page.fill((row % 60 < 5 && column > 40 && column < 360 ? 40 : 235) * light, 4 * at, 4 * at + 3);
}
const shaded = await sublime.openTracer({ width: 400, height: 300, data: page });
const [found, local] = [await shaded.trace({ colors: "bw" }), await shaded.trace({ colors: "bw", threshold: "local" })];
check(found.svg === local.svg && found.colors.length === 2 && found.nodes < 100, `a page in shadow: ${found.nodes} nodes`);
check((await shaded.trace({ colors: "bw", threshold: 128 })).svg !== local.svg, "a number is for the whole page");
shaded.close();
const again = await tracer.trace();
check(again.svg === first.svg, "a run does not depend on those before");

// A slider dragged: only the last of the runs is carried through.
const dragged = [10, 30, 50, 70].map((smoothing) => tracer.trace({ smoothing }));
const ends = (await Promise.all(dragged)).map((run) => run.status);
check(ends.join() === "cancelled,cancelled,cancelled,converted-with-loss", `dragged: ${ends}`);
const controller = new AbortController();
const aborted = tracer.trace({ colors: 6 }, { signal: controller.signal });
controller.abort();
check((await aborted).status === "cancelled", "an aborted run is cancelled");
check((await tracer.trace()).svg === first.svg, "a cancelled run leaves nothing behind");

for (const [bad, why] of [[{ colors: 1 }, "colors"], [{ threshold: 20 }, "threshold"], [{ sharpness: 1 }, "sharpness"]]) {
  const refused = await tracer.trace(bad);
  check(refused.status === "failed" && refused.message.includes(why), `${JSON.stringify(bad)}: ${refused.status} ${refused.message}`);
}
const fromPixels = await sublime.openTracer(picture);
check((await fromPixels.trace()).svg === first.svg, "an ImageData traces as its PNG does");
const closing = fromPixels.trace({ colors: 5 });
fromPixels.close();
check((await closing).status === "cancelled", "closing cancels the run");
check(await fromPixels.trace().then(() => false, () => true), "a closed tracer throws");
for (const [bytes, from] of [[png.subarray(0, 40), "png"], [new Uint8Array(converted.bytes), "svg"], [png, "nothing"]]) {
  check(await sublime.openTracer(bytes, from).then(() => false, (error) => error.message.length > 0), `${from} that cannot be traced is refused`);
}

// Pixel art: its own pixels, found again in an enlarged picture.
const art = ["..kk..", ".krrk.", "krwrrk", "krrrrk", ".krrk.", "..kk.."];
const inks = { ".": [0, 0, 0, 0], k: [20, 20, 40, 255], r: [210, 50, 60, 255], w: [255, 255, 255, 90] };
const ART = 6 * 7;
const sprite = new Uint8ClampedArray(ART * ART * 4);
for (let at = 0; at < ART * ART; at += 1) {
  sprite.set(inks[art[Math.floor(at / ART / 7)][Math.floor((at % ART) / 7)]], 4 * at);
}
const pixelTracer = await sublime.openTracer({ width: ART, height: ART, data: sprite });
const squares = await pixelTracer.trace({ shapes: "pixels" });
check(squares.pixel_size === 7 && squares.warnings.length === 0, `its grid: ${squares.pixel_size} ${squares.message}`);
check(squares.svg.includes('width="42" height="42" viewBox="0 0 6 6"'), "a unit is a square");
check(squares.colors.join() === "#141428,#d2323c,#ffffff5a", `its colours: ${squares.colors}`);
const mixed = await pixelTracer.trace({ shapes: "pixels", smoothing: 5 });
check(mixed.status === "failed" && mixed.message.includes("shapes"), `pixels take no smoothing: ${mixed.message}`);
check((await pixelTracer.trace()).pixel_size === undefined, "curves have no pixel size");
pixelTracer.close();

const formats = await sublime.formats();
const names = formats.find((format) => format.id === "svg").write_options.map((option) => option.name).join();
check(names === "shapes,colors,threshold,smoothing,corners,despeckle", `svg's options: ${names}`);
const paths = await sublime.paths();
check(paths.some((path) => path.from === "png" && path.to === "svg"), "png -> svg is a path");

// How long a slider's step takes, once the engine has warmed up.
const times = {};
for (const [name, values] of [["colors", [3, 4]], ["despeckle", [4, 5]], ["smoothing", [40, 60]]]) {
  let least = Infinity;
  for (let round = 0; round < 8; round += 1) {
    const start = performance.now();
    await tracer.trace({ [name]: values[round % 2] });
    least = Math.min(least, performance.now() - start);
  }
  times[name] = `${least.toFixed(0)} ms`;
}
tracer.close();
if (isThreaded) {
  sublime.close();
}
if (failures) {
  process.exit(1);
}
console.log(`trace: ok (a change at 1000 x 1000: ${Object.entries(times).map(([name, time]) => `${name} ${time}`).join(", ")})`);
