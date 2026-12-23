// Animations a frame at a time under node: `openAnimation` on the fixtures
// of tests/fixtures/animation against what Pillow and ffmpeg compose of
// them, and `createAnimationEncoder` there and back in every format, on the
// plain loader or (`threads`) the threaded one. Run from the repository
// root:
//   node wasm/animation.mjs <module.wasm> [threads]
import { readdirSync, readFileSync } from "node:fs";
import { crc32 } from "node:zlib";
import { Sublime } from "./sublime.js";
import { SublimeThreads } from "./sublime-threads.js";

const [wasmPath = "wasm/target/wasm32-unknown-unknown/release/sublime_wasm.wasm", loader] = process.argv.slice(2);
const onThreads = loader === "threads";
const sublime = onThreads
  ? await SublimeThreads.load(readFileSync(wasmPath), { threads: 4, fallback: false })
  : await Sublime.load(readFileSync(wasmPath));

let checks = 0;
const failures = [];
const check = (condition, message) => {
  checks += 1;
  if (!condition) failures.push(message);
};
/** The error `work` ends in, thrown or by its promise. */
const refusal = async (work) => {
  try {
    await work();
  } catch (error) {
    return error.message;
  }
  return "";
};
const directory = "tests/fixtures/animation";
const clear = (data) => {
  const pixels = data.slice();
  for (let at = 0; at < pixels.length; at += 4) if (pixels[at + 3] === 0) pixels.fill(0, at, at + 4);
  return pixels;
};
const sums = async (animation) => {
  const found = [];
  for await (const frame of animation) found.push(`${frame.delay.toFixed(3)} ${crc32(clear(frame.data)).toString(16).padStart(8, "0")}`);
  return found.join("\n");
};

for (const name of readdirSync(directory).filter((file) => !file.endsWith(".expected"))) {
  const bytes = readFileSync(`${directory}/${name}`);
  const [head, ...frames] = readFileSync(`${directory}/${name}.expected`, "utf8").trim().split("\n");
  const animation = await sublime.openAnimation(bytes);
  check(`${animation.width} ${animation.height} ${animation.plays}` === head, `${name}: ${animation.width} by ${animation.height}, ${animation.plays} plays`);
  check(animation.frameCount === frames.length && animation.broken === null, `${name}: ${animation.frameCount} frames, ${JSON.stringify(animation.broken)}`);
  check(animation.delays.map((delay) => delay.toFixed(3)).join() === frames.map((line) => line.split(" ")[0]).join(), `${name}: delays ${animation.delays}`);
  check(await sums(animation) === frames.join("\n"), `${name}: its frames`);
  const isOpaqueOrNot = !/glass|gray16|interlaced\.apng|webp/.test(name);
  for (const format of ["gif", "apng", "webp"]) {
    if (format === "gif" && !isOpaqueOrNot) continue;
    const source = await sublime.openAnimation(bytes);
    const encoder = await sublime.createAnimationEncoder(format, { width: source.width, height: source.height, plays: source.plays });
    // A frame goes from the one to the other as it is.
    for (let frame = await source.nextFrame(); frame; frame = await source.nextFrame()) await encoder.addFrame(frame);
    source.close();
    const { bytes: file, losses } = await encoder.finish();
    const back = await sublime.openAnimation(file);
    if (losses.some((loss) => loss.includes("more colours"))) continue;
    const pixels = (text) => text.split("\n").map((line) => line.split(" ")[1]).join();
    check(pixels(await sums(back)) === pixels(frames.join("\n")), `${name} by frames to ${format}: ${losses}`);
  }
}

// A page's own frames: delays, `ImageData`, `onData`, one buffer drawn into
// again and again without waiting, and the options.
const width = 48;
const height = 32;
const paint = (data, step) => {
  for (let at = 0; at < width * height; at += 1) {
    data.set([(at % width) * 5, step * 20, Math.floor(at / width) * 7, 255], at * 4);
  }
};
for (const format of ["gif", "apng", "webp"]) {
  const pieces = [];
  const encoder = await sublime.createAnimationEncoder(format, {
    width, height, plays: 2, effort: "fast", ...(format === "gif" ? { quality: 100, dither: "none" } : {}), onData: (bytes, position) => { pieces.push([bytes, position]); },
  });
  const data = new Uint8ClampedArray(width * height * 4);
  const added = [];
  for (let step = 0; step < 6; step += 1) {
    paint(data, step);
    added.push(encoder.addFrame({ data, width, height }, { delay: 30 + step * 10 }));
  }
  const finished = encoder.finish();
  await Promise.all(added);
  const { bytes, losses } = await finished;
  check(bytes === null, `${format}: with onData the bytes are not kept`);
  check(Array.isArray(losses) && losses.length === (format === "gif" ? 1 : 0), `${format}: losses ${losses}`);
  const file = new Uint8Array(Math.max(...pieces.map(([piece, position]) => position + piece.length)));
  for (const [piece, position] of pieces) file.set(piece, position);
  const back = await sublime.openAnimation(file);
  check(back.format === format && back.frameCount === 6 && back.plays === 2 && back.duration === 330, `${format}: ${back.frameCount} frames, ${back.plays} plays, ${back.duration} ms`);
  const first = await back.nextFrame();
  await back.nextFrame();
  await back.rewind();
  const again = await back.nextFrame();
  check(again.index === 0 && crc32(again.data) === crc32(first.data), `${format}: rewound to the first frame`);
  paint(data, 0);
  if (format !== "gif") check(crc32(first.data) === crc32(data), `${format}: a frame waits with the pixels it was given`);
  back.close();
  check((await refusal(() => back.nextFrame())).includes("closed"), `${format}: a closed animation says so`);
  check((await refusal(() => encoder.addFrame(data, { delay: 1 }))).includes("finished"), `${format}: a finished encoder says so`);
}

// What browsers show, beside what the file says.
const hasty = await sublime.openAnimation(readFileSync(`${directory}/delays.gif`));
const shown = [];
for await (const frame of hasty) shown.push(`${frame.delay}:${frame.shownDelay}`);
check(shown.join() === "0:100,10:100,20:20,655350:655350", `delays stated and shown: ${shown}`);

// A GIF as LimeKit's tools make one: every frame observed, then added, one
// palette of a count, a dither, lossy; and the file as it grows.
{
  const frames = Array.from({ length: 6 }, (_, step) => {
    const data = new Uint8ClampedArray(width * height * 4);
    paint(data, step);
    return data;
  });
  const sizes = {};
  for (const [name, options, observes] of [
    ["frames", {}, false], ["shared", {}, true], ["few", { colors: 8, dither: "none" }, true], ["ordered", { dither: "ordered" }, true], ["lossy", { lossy: 80 }, true],
  ]) {
    const seen = [];
    const encoder = await sublime.createAnimationEncoder("gif", { width, height, ...options, onData: (bytes, position) => { seen.push([position, bytes.length]); } });
    if (observes) for (const data of frames) await encoder.observe(data);
    const grown = [];
    for (const data of frames) {
      await encoder.addFrame(data, { delay: 40 });
      grown.push(encoder.size);
    }
    check(grown[0] === 0 && grown.every((size, index) => index === 0 || size > grown[index - 1]), `${name}: the size after each frame: ${grown}`);
    check(seen.length === 5, `${name}: onData as frames are written, ${seen.length} times before finish`);
    check(!observes || (await refusal(() => encoder.observe(frames[0]))).includes("before the first"), `${name}: observing after a frame`);
    await encoder.finish();
    sizes[name] = encoder.size;
    check(seen.at(-1)[0] + seen.at(-1)[1] === encoder.size, `${name}: the last bytes end the file`);
  }
  check(sizes.lossy < sizes.shared && sizes.few < sizes.shared, `sizes ${JSON.stringify(sizes)}`);
  // A search for a size stops early.
  const stopped = await sublime.createAnimationEncoder("gif", { width, height });
  let added = 0;
  for (const data of frames) {
    await stopped.addFrame(data, { delay: 40 });
    added += 1;
    if (stopped.size > sizes.frames / 3) break;
  }
  stopped.close();
  check(added < 6, `stopped after ${added} frames`);
}

// An APNG in a palette given: its order and every colour kept, translucent
// ones too; repeats merged when asked.
{
  const palette = [[10, 200, 30, 255], [0, 0, 255, 100], [0, 0, 0, 0], [255, 0, 0, 255], [1, 2, 3, 7]];
  const data = Uint8Array.from({ length: width * height * 4 }, (_, at) => palette[(at >> 2) % 5][at % 4]);
  const other = Uint8Array.from({ length: width * height * 4 }, (_, at) => palette[(at >> 4) % 5][at % 4]);
  const encoder = await sublime.createAnimationEncoder("apng", { width, height, palette, mergeRepeats: true });
  for (const frame of [data, data, other]) await encoder.addFrame(frame, { delay: 50 });
  const { bytes } = await encoder.finish();
  const at = Buffer.from(bytes).indexOf("PLTE") + 4;
  check(palette.flatMap((color) => color.slice(0, 3)).every((value, index) => bytes[at + index] === value), "the palette in its order");
  const back = await sublime.openAnimation(bytes);
  check(back.delays.join() === "100,50", `repeats merged: ${back.delays}`);
  const [one, two] = [await back.nextFrame(), await back.nextFrame()];
  check(crc32(one.data) === crc32(data) && crc32(two.data) === crc32(other), "every pixel as given");
  back.close();
  const strict = await sublime.createAnimationEncoder("apng", { width, height, palette: new Uint8Array([0, 0, 0, 255]) });
  await strict.addFrame(data, { delay: 1 });
  check((await refusal(() => strict.finish())).includes("palette lacks"), "a colour the palette lacks");
}

// Refusals, and that they leave the module working.
const code = async (work) => {
  try {
    await work();
  } catch (error) {
    return `${error.name} ${error.code}`;
  }
  return "";
};
check(await code(() => sublime.openAnimation(new Uint8Array([1, 2, 3]))) === "AnimationError not-animation", "bytes that are no animation");
const cut = readFileSync(`${directory}/keep.gif`);
const short = await sublime.openAnimation(cut.subarray(0, cut.length - 30));
check(short.frameCount === 5 && short.broken.code === "truncated" && short.broken.frame === 5, `a cut file: ${short.frameCount} frames, ${JSON.stringify(short.broken)}`);
let whole = 0;
for await (const frame of short) whole += frame.data.length === 20 * 16 * 4 ? 1 : 0;
check(whole === 5, "its whole frames are given, then none");
// Damage inside a frame's data shows when it is reached: the frames before
// it are good, and there is no error.
const spoiled = new Uint8Array(cut);
const third = [...spoiled.keys()].filter((at) => spoiled[at] === 0x21 && spoiled[at + 1] === 0xf9)[2];
spoiled.fill(0xff, third + 21, third + 25);
const hurt = await sublime.openAnimation(spoiled);
check(hurt.frameCount === 6 && hurt.broken === null, "damage inside a frame is not known before");
const good = [];
for (let frame = await hurt.nextFrame(); frame; frame = await hurt.nextFrame()) good.push(frame);
check(good.length === 2 && hurt.broken.code === "damaged" && hurt.broken.frame === 2 && await hurt.nextFrame() === null, `damage: ${good.length} frames, ${JSON.stringify(hurt.broken)}`);
// Frames held together are each their own.
check(good[0].data.buffer !== good[1].data.buffer && crc32(good[0].data) !== crc32(good[1].data), "a frame is the caller's: the next does not write over it");
await hurt.rewind();
check((await hurt.nextFrame()).index === 0, "a broken animation starts again");
hurt.close();
const unended = await sublime.openAnimation(readFileSync(`${directory}/no-trailer.gif`));
check(unended.broken === null && unended.warnings[0].code === "no-trailer", `no end mark: ${JSON.stringify(unended.warnings)}`);
unended.close();
// The limit on pixels: 20 by 16 is 320.
check(await code(() => sublime.openAnimation(cut, { maxPixels: 319 })) === "AnimationError too-large", "a canvas over maxPixels");
(await sublime.openAnimation(cut, { maxPixels: 320 })).close();
const vast = new Uint8Array(cut);
vast.set([0xff, 0xff, 0xff, 0xff], 6);
check(await code(() => sublime.openAnimation(vast, { maxPixels: 40_000_000 })) === "AnimationError too-large", "a canvas of 4 billion pixels");
check(await code(() => sublime.openAnimation(vast)) === "AnimationError too-large", "and without a limit given");
check((await refusal(() => sublime.createAnimationEncoder("bmp", { width, height }))).includes("not bmp"), "an animation in no format of animations");
check((await refusal(() => sublime.createAnimationEncoder("gif", { width, height, colour: 3 }))).includes("colour"), "an unknown option");
check((await refusal(() => sublime.createAnimationEncoder("gif", { width: 0, height }))).includes("width"), "no width");
const strict = await sublime.createAnimationEncoder("gif", { width, height });
check((await refusal(() => strict.addFrame(new Uint8Array(7), { delay: 10 }))).includes("RGBA"), "pixels of the wrong length");
check((await refusal(() => strict.addFrame(new Uint8Array(width * height * 4)))).includes("delay"), "a frame without a delay");
strict.close();
// Many opened and closed: their places are used again.
for (let count = 0; count < 200; count += 1) (await sublime.openAnimation(cut)).close();

await sublime.close?.();
if (failures.length) {
  console.error(failures.join("\n"));
  console.error(`${failures.length} of ${checks} animation checks failed`);
  process.exit(1);
}
console.log(`${wasmPath}${onThreads ? " (threads)" : ""}: ${checks} animation checks passed`);
