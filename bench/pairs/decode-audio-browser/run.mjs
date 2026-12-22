// `decodeAudio` against `decodeAudioData` in real browsers, by hand, for
// DOCS/benchmarks/decode-audio-wasm.md:
//
//   node bench/pairs/decode-audio-browser/run.mjs <directory> <browser> [rounds] [modes] [files] [-- extra browser flags]
//
// <directory> holds hour.mp3, hour.flac and hour.wav (an hour of stereo
// 44.1 kHz; bench/pairs/decode-audio-wasm.sh makes them). <browser> is
// `chrome` (google-chrome on the PATH, or $CHROME), `firefox` or `brave`
// (their flatpaks). Serves this directory, wasm/ and the built modules on
// 127.0.0.1 only, cross-origin isolated, opens page.html headless once a
// case (a fresh profile each), and samples the proportional set size of
// the browser's processes every 100 ms. Each line is the page's result
// and that peak. `serve` as the browser only serves, for a browser
// opened by hand.
//
// Environment: CHROME (the binary), BENCH_CPUS (`taskset -c` for the
// browser), BENCH_LOADERS (another directory of loaders, 1.5.0's to
// compare), BENCH_SOCKETS (a short $TMPDIR for Chrome's socket),
// BENCH_LOG (the browser's output, with Chrome's console), BENCH_VERBOSE
// (each request). The modes are in page.html.
import { spawn, execFileSync } from "node:child_process";
import { createServer } from "node:http";
import { mkdtempSync, readFileSync, readdirSync, rmSync, statSync, createReadStream, mkdirSync, openSync } from "node:fs";
import { join, extname, resolve } from "node:path";
import { homedir } from "node:os";

const separator = process.argv.indexOf("--");
const args = separator < 0 ? process.argv.slice(2) : process.argv.slice(2, separator);
const extra = separator < 0 ? [] : process.argv.slice(separator + 1);
const [directory, browser, roundsText = "2", modesText = "native,drop,copy", filesText = "hour.mp3,hour.flac,hour.wav"] = args;
const rounds = Number(roundsText);
const root = resolve(new URL("../../..", import.meta.url).pathname);
const here = resolve(new URL(".", import.meta.url).pathname);
const modules = {
  "sublime-fast.wasm": join(root, "wasm/target/wasm32-unknown-unknown/fast/sublime_wasm.wasm"),
  "sublime.wasm": join(root, "wasm/target/wasm32-unknown-unknown/release/sublime_wasm.wasm"),
  "sublime-threads.wasm": join(root, "wasm/target/wasm32-wasip1-threads/fast/sublime_wasm.wasm"),
};
const types = { ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".wasm": "application/wasm" };

let waiting = null;
const server = createServer((request, response) => {
  if (process.env.BENCH_VERBOSE) console.error(request.method, request.url);
  const headers = {
    "Cross-Origin-Opener-Policy": "same-origin",
    "Cross-Origin-Embedder-Policy": "require-corp",
    "Cache-Control": "no-store",
  };
  if (request.method === "POST" && request.url === "/result") {
    let body = "";
    request.on("data", (part) => { body += part; });
    request.on("end", () => {
      response.writeHead(204, headers).end();
      waiting?.(JSON.parse(body));
    });
    return;
  }
  const url = new URL(request.url, "http://127.0.0.1");
  let path = null;
  // $BENCH_LOADERS: the loaders from elsewhere (an older checkout's, to compare).
  if (url.pathname.startsWith("/wasm/")) path = join(process.env.BENCH_LOADERS ?? join(root, "wasm"), url.pathname.slice(6));
  else if (url.pathname.startsWith("/module/")) path = modules[url.pathname.slice(8)];
  else if (url.pathname.startsWith("/files/")) path = join(directory, url.pathname.slice(7));
  else path = join(here, url.pathname.slice(1));
  let size;
  try {
    size = statSync(path).size;
  } catch {
    response.writeHead(404, headers).end();
    return;
  }
  response.writeHead(200, { ...headers, "Content-Type": types[extname(path)] ?? "application/octet-stream", "Content-Length": size });
  createReadStream(path).pipe(response);
});
await new Promise((done) => server.listen(0, "127.0.0.1", done));
const port = server.address().port;

/** Every process under `pid`, it included. */
function tree(pid) {
  const parents = new Map();
  for (const entry of readdirSync("/proc")) {
    if (!/^\d+$/.test(entry)) continue;
    try {
      const stat = readFileSync(`/proc/${entry}/stat`, "utf8");
      const parent = Number(stat.slice(stat.lastIndexOf(")") + 2).split(" ")[1]);
      if (!parents.has(parent)) parents.set(parent, []);
      parents.get(parent).push(Number(entry));
    } catch { /* gone */ }
  }
  const all = [pid];
  for (let index = 0; index < all.length; index += 1) all.push(...(parents.get(all[index]) ?? []));
  return all;
}

function pss(pids) {
  let total = 0;
  for (const pid of pids) {
    try {
      const match = /^Pss:\s+(\d+) kB/m.exec(readFileSync(`/proc/${pid}/smaps_rollup`, "utf8"));
      if (match) total += Number(match[1]) * 1024;
    } catch { /* gone */ }
  }
  return total;
}

function command(url, profile) {
  const chromium = ["--headless=new", "--enable-logging=stderr", "--log-level=0", `--user-data-dir=${profile}`, "--no-first-run", "--no-default-browser-check", "--disable-extensions", ...extra, url];
  if (browser === "chrome") return [process.env.CHROME ?? "google-chrome", chromium];
  if (browser === "brave") return ["flatpak", ["run", "com.brave.Browser", ...chromium]];
  if (browser === "firefox") return ["flatpak", ["run", "org.mozilla.firefox", "--headless", "--no-remote", "--profile", profile, ...extra, url]];
  throw new Error(`no browser ${browser}`);
}

function version() {
  try {
    if (browser === "chrome") return execFileSync(process.env.CHROME ?? "google-chrome", ["--version"]).toString().trim();
    if (browser === "brave") return execFileSync("flatpak", ["run", "com.brave.Browser", "--version"]).toString().trim();
    return execFileSync("flatpak", ["run", "org.mozilla.firefox", "--version"]).toString().trim();
  } catch (error) {
    return String(error);
  }
}

console.log(`# ${version()}; flags: ${extra.join(" ") || "none"}; port ${port}`);
if (browser === "serve") {
  // Only the server, for a browser opened by hand.
  console.log(`http://127.0.0.1:${port}/page.html?file=hour.mp3&mode=drop`);
  await new Promise(() => {});
}
// Flatpaks see their own app directory; a profile there.
const profiles = browser === "chrome" ? join(root, "temp/tmp") : join(homedir(), ".var/app", browser === "brave" ? "com.brave.Browser" : "org.mozilla.firefox", "cache");
mkdirSync(profiles, { recursive: true });
for (let round = 1; round <= rounds; round += 1) {
  for (const file of filesText.split(",")) {
    for (const mode of modesText.split(",")) {
      const profile = mkdtempSync(join(profiles, "bench-profile-"));
      const url = `http://127.0.0.1:${port}/page.html?file=${file}&mode=${mode}&run=${round}`;
      // $BENCH_CPUS: the browser kept to these cores (`taskset -c`), to tell a
      // performance core from an efficiency one.
      const [browserProgram, browserArgv] = command(url, profile);
      const [program, argv] = process.env.BENCH_CPUS ? ["taskset", ["-c", process.env.BENCH_CPUS, browserProgram, ...browserArgv]] : [browserProgram, browserArgv];
      // $BENCH_LOG: the browser's own output, for when a page says nothing.
      const output = process.env.BENCH_LOG ? openSync(process.env.BENCH_LOG, "a") : "ignore";
      // Chrome puts a socket in $TMPDIR, whose path must be short.
      const env = { ...process.env, TMPDIR: process.env.BENCH_SOCKETS ?? "/tmp" };
      const child = spawn(program, argv, { stdio: ["ignore", output, output], detached: true, env });
      let peak = 0;
      let baseline = null;
      const sampler = setInterval(() => {
        const now = pss(tree(child.pid));
        if (baseline === null && now > 0) baseline = now;
        peak = Math.max(peak, now);
      }, 100);
      const result = await Promise.race([
        new Promise((done) => { waiting = done; }),
        new Promise((done) => setTimeout(() => done({ error: "timed out after 300 s" }), 300_000)),
      ]);
      waiting = null;
      clearInterval(sampler);
      // Only what this run started: its process group and every process
      // under it. Never `flatpak kill`, which would end a browser the
      // user has open.
      const ours = tree(child.pid);
      try { process.kill(-child.pid, "SIGKILL"); } catch { /* gone */ }
      for (const pid of ours) {
        try { process.kill(pid, "SIGKILL"); } catch { /* gone */ }
      }
      await new Promise((done) => setTimeout(done, 1500));
      rmSync(profile, { recursive: true, force: true });
      delete result.userAgent;
      console.log(JSON.stringify({ browser, round, ...result, peakPssMB: Math.round(peak / 1e6) }));
    }
  }
}
server.close();
// The last case's time limit would keep node waiting.
process.exit(0);
