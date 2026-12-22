// The files render.mjs made, in a real browser, by hand:
//
//   node bench/pairs/smart-render/browser.mjs <directory> [chrome|firefox] [files]
//
// Serves this directory, wasm/, the built module and <directory> on
// 127.0.0.1 only and opens page.html headless once a case, a fresh profile
// each: `chrome` is google-chrome on the PATH or $CHROME, `firefox` its
// flatpak. Each line is what the page found, `ok` when every frame shown,
// played and sought to, was the one its time calls for. `source.mp4` as
// the file is the control: the source, one encoder's from end to end.
// $SEEKS (`100.18.150`) are the frames sought to instead of the page's 60.
import { spawn } from "node:child_process";
import { createReadStream, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync } from "node:fs";
import { createServer } from "node:http";
import { homedir } from "node:os";
import { extname, join, resolve } from "node:path";

const [directory, browser = "chrome", filesText] = process.argv.slice(2);
const root = resolve(new URL("../../..", import.meta.url).pathname);
const here = resolve(new URL(".", import.meta.url).pathname);
const files = filesText ? filesText.split(",") : readdirSync(directory).filter((name) => /avc[13]-|joined-/.test(name)).sort();
const types = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm" };
let waiting = null;
const server = createServer((request, response) => {
  if (request.method === "POST" && request.url === "/result") {
    let body = "";
    request.on("data", (part) => { body += part; });
    request.on("end", () => {
      response.writeHead(204).end();
      waiting?.(JSON.parse(body));
    });
    return;
  }
  const { pathname } = new URL(request.url, "http://127.0.0.1");
  const path = pathname.startsWith("/wasm/") ? join(root, "wasm", pathname.slice(6))
    : pathname.startsWith("/module/") ? join(root, "wasm/target/wasm32-unknown-unknown/release/sublime_wasm.wasm")
      : pathname.startsWith("/files/") ? join(directory, pathname.slice(7))
        : join(here, pathname.slice(1));
  let size;
  try {
    ({ size } = statSync(path));
  } catch {
    response.writeHead(404).end();
    return;
  }
  response.writeHead(200, { "Content-Type": types[extname(path)] ?? "application/octet-stream", "Content-Length": size, "Cache-Control": "no-store" });
  createReadStream(path).pipe(response);
});
await new Promise((done) => server.listen(0, "127.0.0.1", done));
const { port } = server.address();

/** Every process under `pid`, it included. */
function tree(pid) {
  const parents = new Map();
  for (const entry of readdirSync("/proc").filter((name) => /^\d+$/.test(name))) {
    try {
      const stat = readFileSync(`/proc/${entry}/stat`, "utf8");
      const parent = Number(stat.slice(stat.lastIndexOf(")") + 2).split(" ")[1]);
      parents.set(parent, [...(parents.get(parent) ?? []), Number(entry)]);
    } catch { /* gone */ }
  }
  const all = [pid];
  for (let index = 0; index < all.length; index += 1) {
    all.push(...(parents.get(all[index]) ?? []));
  }
  return all;
}

const profiles = browser === "chrome" ? join(root, "temp/tmp") : join(homedir(), ".var/app/org.mozilla.firefox/cache");
mkdirSync(profiles, { recursive: true });
let failed = false;
for (const file of files) {
  const fragmented = file.includes("fragmented");
  const entry = file.includes("avc3") ? "avc3" : "avc1";
  const hows = ["file", ...(fragmented ? ["mse"] : []), ...((entry === "avc3" || file.includes("joined")) && file.endsWith("mp4") ? ["webcodecs"] : [])];
  for (const how of hows) {
    const profile = mkdtempSync(join(profiles, "smart-profile-"));
    const codec = encodeURIComponent(`video/mp4; codecs="${entry}.64000d, mp4a.40.2"`);
    const url = `http://127.0.0.1:${port}/page.html?file=${file}&how=${how}&codec=${codec}&seeks=${process.env.SEEKS ?? ""}`;
    const [program, argv] = browser === "chrome"
      ? [process.env.CHROME ?? "google-chrome", ["--headless=new", `--user-data-dir=${profile}`, "--no-first-run", "--no-default-browser-check", "--disable-extensions", "--autoplay-policy=no-user-gesture-required", url]]
      : ["flatpak", ["run", "org.mozilla.firefox", "--headless", "--no-remote", "--profile", profile, url]];
    // Chrome puts a socket in $TMPDIR, whose path must be short.
    const child = spawn(program, argv, { stdio: "ignore", detached: true, env: { ...process.env, TMPDIR: "/tmp" } });
    const result = await Promise.race([
      new Promise((done) => { waiting = done; }),
      new Promise((done) => setTimeout(() => done({ file, how, error: "timed out after 90 s" }), 90_000)),
    ]);
    waiting = null;
    // Only what this run started: its process group and what is under it.
    const ours = tree(child.pid);
    try { process.kill(-child.pid, "SIGKILL"); } catch { /* gone */ }
    for (const pid of ours) {
      try { process.kill(pid, "SIGKILL"); } catch { /* gone */ }
    }
    await new Promise((done) => setTimeout(done, 400));
    rmSync(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
    const good = !result.error && !result.bufferError
      && (how === "webcodecs"
        ? result.decoded.frames === 192 && result.decoded.wrongCount === 0 && !result.decoded.failure
        : result.played.wrongCount === 0 && result.sought.wrongCount === 0 && (file === "source.mp4" || Math.abs(result.duration - 6.4) < 0.1));
    failed ||= !good;
    console.log(`${good ? "ok  " : "FAIL"} ${JSON.stringify(result)}`);
  }
}
server.close();
process.exit(failed ? 1 : 0);
