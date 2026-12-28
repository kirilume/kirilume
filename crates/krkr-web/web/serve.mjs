// Static server for the Kirilume web game demo.
// Usage: node serve.mjs [--port 8138] [--game-dir <local game dir>]
// Serves index.html / game-worker.js / krkr_web.wasm from this directory and
// exposes the game directory as /game-manifest.json + /game/<path> so the
// worker can seed it into OPFS.
import { createServer } from "node:http";
import { readFile, readdir, stat } from "node:fs/promises";
import { dirname, join, extname, resolve, relative, sep } from "node:path";
import { fileURLToPath } from "node:url";

const dir = dirname(fileURLToPath(import.meta.url));
const args = process.argv.slice(2);
function arg(name, fallback) {
  const i = args.indexOf(name);
  return i >= 0 && args[i + 1] ? args[i + 1] : fallback;
}
const port = Number(arg("--port", "8138"));
const gameDir = arg("--game-dir", "");

const types = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".wasm": "application/wasm",
  ".json": "application/json",
};

async function walk(d, prefix, out) {
  for (const name of await readdir(d)) {
    const p = join(d, name);
    const st = await stat(p);
    const rel = prefix ? prefix + "/" + name : name;
    if (st.isDirectory()) await walk(p, rel, out);
    else out.push({ path: rel, size: st.size });
  }
}

let manifest = null;
async function getManifest() {
  if (manifest) return manifest;
  if (!gameDir) throw new Error("--game-dir not set");
  const files = [];
  await walk(resolve(gameDir), "", files);
  files.sort((a, b) => a.path.localeCompare(b.path));
  manifest = { files };
  return manifest;
}

createServer(async (req, res) => {
  const url = (req.url || "/").split("?")[0];
  try {
    if (url === "/game-manifest.json") {
      const m = await getManifest();
      res.writeHead(200, { "content-type": "application/json", "cache-control": "no-store" });
      res.end(JSON.stringify(m));
      return;
    }
    if (url.startsWith("/game/")) {
      if (!gameDir) throw new Error("--game-dir not set");
      const rel = decodeURIComponent(url.slice("/game/".length));
      const rootAbs = resolve(gameDir);
      const fileAbs = resolve(rootAbs, rel);
      if (relative(rootAbs, fileAbs).startsWith("..") || relative(rootAbs, fileAbs).includes(".." + sep)) {
        res.writeHead(400);
        res.end("bad path");
        return;
      }
      const data = await readFile(fileAbs);
      res.writeHead(200, { "content-type": "application/octet-stream", "cache-control": "no-store" });
      res.end(data);
      return;
    }
    const file = join(dir, url === "/" ? "index.html" : url.replace(/^\/+/, ""));
    const data = await readFile(file);
    res.writeHead(200, { "content-type": types[extname(file)] || "application/octet-stream", "cache-control": "no-store" });
    res.end(data);
  } catch (e) {
    res.writeHead(404);
    res.end("not found: " + e.message);
  }
}).listen(port, "127.0.0.1", () => {
  console.log(`serving ${dir} on http://127.0.0.1:${port}/  game-dir=${gameDir || "(none)"}`);
});
