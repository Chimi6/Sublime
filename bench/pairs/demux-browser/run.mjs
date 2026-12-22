// `openDemuxer` into WebCodecs in a real browser, by hand, for
// DOCS/benchmarks/demux.md:
//
//   node bench/pairs/demux-browser/run.mjs <directory> [files] [loaders] [wheres] [mode] [-- extra browser flags]
//
// <directory> holds the files (tests/fixtures/demux). Serves this
// directory, wasm/ and the built modules on 127.0.0.1 only, cross-origin
// isolated, and opens page.html in headless Chrome (google-chrome on the
// PATH, or $CHROME) once a case, a fresh profile each. Each line is the
// page's result: for every track whether the browser takes the
// configuration the demuxer gives, how many frames came out of decoding
// every packet, and for a video track the same from each later key.
// With the mode `time` nothing is decoded and the opening, the index and
// the reading of packets are timed (a file of any size); a Matroska, WebM
// or MPEG-TS file is opened lazily first (its Cues, a key frame by time,
// its first packets), then read through.
// The modules are those scripts/check-wasm.sh builds.
import { spawn, execFileSync } from "node:child_process";
import { createServer } from "node:http";
import { mkdtempSync, readdirSync, readFileSync, rmSync, statSync, createReadStream, mkdirSync } from "node:fs";
import { join, extname, resolve } from "node:path";

const separator = process.argv.indexOf("--");
const args = separator < 0 ? process.argv.slice(2) : process.argv.slice(2, separator);
const extra = separator < 0 ? [] : process.argv.slice(separator + 1);
const [directory, filesText, loadersText = "small", wheresText = "worker", mode = "decode"] = args;
const root = resolve(new URL("../../..", import.meta.url).pathname);
const here = resolve(new URL(".", import.meta.url).pathname);
const files = filesText ? filesText.split(",") : readdirSync(directory).filter((name) => /\.(mp4|mov|m4a|3gp|mkv|webm|ts)$/.test(name)).sort();
const modules = {
  "sublime-fast.wasm": join(root, "wasm/target/wasm32-unknown-unknown/fast/sublime_wasm.wasm"),
  "sublime.wasm": join(root, "wasm/target/wasm32-unknown-unknown/release/sublime_wasm.wasm"),
  "sublime-threads.wasm": join(root, "wasm/target/wasm32-wasip1-threads/fast/sublime_wasm.wasm"),
};
const types = { ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".wasm": "application/wasm" };

let waiting = null;
const server = createServer((request, response) => {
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
  if (url.pathname.startsWith("/wasm/")) path = join(root, "wasm", url.pathname.slice(6));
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

const chrome = process.env.CHROME ?? "google-chrome";
console.log(`# ${execFileSync(chrome, ["--version"]).toString().trim()}; flags: ${extra.join(" ") || "none"}`);
const profiles = join(root, "temp/tmp");
mkdirSync(profiles, { recursive: true });
for (const file of files) {
  for (const loader of loadersText.split(",")) {
    for (const where of wheresText.split(",")) {
      const profile = mkdtempSync(join(profiles, "demux-profile-"));
      const url = `http://127.0.0.1:${port}/page.html?file=${file}&loader=${loader}&where=${where}&mode=${mode}`;
      const argv = ["--headless=new", `--user-data-dir=${profile}`, "--no-first-run", "--no-default-browser-check", "--disable-extensions", ...extra, url];
      // Chrome puts a socket in $TMPDIR, whose path must be short.
      const child = spawn(chrome, argv, { stdio: "ignore", detached: true, env: { ...process.env, TMPDIR: "/tmp" } });
      const result = await Promise.race([
        new Promise((done) => { waiting = done; }),
        new Promise((done) => setTimeout(() => done({ file, loader, where, error: "timed out after 600 s" }), 600_000)),
      ]);
      waiting = null;
      // Only what this run started: its process group and every process under it.
      const ours = tree(child.pid);
      try { process.kill(-child.pid, "SIGKILL"); } catch { /* gone */ }
      for (const pid of ours) {
        try { process.kill(pid, "SIGKILL"); } catch { /* gone */ }
      }
      await new Promise((done) => setTimeout(done, 500));
      rmSync(profile, { recursive: true, force: true });
      console.log(JSON.stringify(result));
    }
  }
}
server.close();
process.exit(0);
