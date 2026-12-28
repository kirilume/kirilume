// Kirilume web game worker (module worker): seeds a game directory into
// OPFS, installs the `globalThis.__krkr_opfs` import object, loads the
// wasm-bindgen glue (pkg/krkr_web.js), initialises WebGPU when available and
// drives the engine (async tick: WebGPU readback awaits map_async), streaming
// RGBA frames to the page.

import init, * as engine from "./pkg/krkr_web.js";

let rootDir = null;
const handles = new Map(); // OPFS path -> FileSystemSyncAccessHandle
let pending = Promise.resolve();

const RUN_MS = 5000; // demo run time before reporting "finished"
const TICK_MS = 16;

function post(msg) {
  postMessage(msg);
}
function log(line) {
  post({ type: "log", line });
}

async function parentDir(path, create) {
  const parts = path.split("/");
  parts.pop();
  let dir = rootDir;
  for (const p of parts) {
    dir = await dir.getDirectoryHandle(p, { create });
  }
  return dir;
}
async function openSyncHandle(path, create) {
  const dir = await parentDir(path, create);
  const name = path.split("/").pop();
  const fh = await dir.getFileHandle(name, { create });
  const ah = await fh.createSyncAccessHandle();
  handles.set(path, ah);
  return ah;
}
function dropHandle(path) {
  const ah = handles.get(path);
  if (ah) {
    try {
      ah.close();
    } catch (e) {
      /* ignore */
    }
    handles.delete(path);
  }
}
function releaseAllHandles() {
  for (const key of [...handles.keys()]) dropHandle(key);
}
function enqueue(fn) {
  pending = pending.then(fn).catch((e) => log("persist error: " + e));
  return pending;
}
function persistWrite(path, bytes) {
  const ah = handles.get(path);
  if (ah) {
    try {
      ah.truncate(0);
      ah.write(bytes, { at: 0 });
      ah.flush();
      return 0;
    } catch (e) {
      log("sync opfs write failed for " + path + ": " + e);
      return -2;
    }
  }
  const copy = bytes.slice();
  enqueue(async () => {
    let h = handles.get(path);
    if (!h) {
      dropHandle(path);
      h = await openSyncHandle(path, true);
    }
    h.truncate(0);
    h.write(copy, { at: 0 });
    h.flush();
  });
  return 0;
}

// --- JS implementation of the `globalThis.__krkr_opfs` imports --------------
globalThis.__krkr_opfs = {
  opfs_write_file(path, data) {
    return persistWrite(path, data);
  },
  opfs_read_file(path) {
    const ah = handles.get(path);
    if (!ah) return undefined;
    try {
      const size = ah.getSize();
      const buf = new Uint8Array(size);
      const n = ah.read(buf, { at: 0 });
      return buf.subarray(0, n);
    } catch (e) {
      log("opfs read failed: " + e);
      return undefined;
    }
  },
  opfs_file_size(path) {
    const ah = handles.get(path);
    if (!ah) return -1n;
    try {
      return BigInt(ah.getSize());
    } catch (e) {
      return -2n;
    }
  },
  opfs_read_at(path, offset, len) {
    const ah = handles.get(path);
    if (!ah) return undefined;
    try {
      const buf = new Uint8Array(Number(len));
      const n = ah.read(buf, { at: Number(offset) });
      return buf.subarray(0, n);
    } catch (e) {
      log("opfs read_at failed: " + e);
      return undefined;
    }
  },
  opfs_remove_file(path) {
    dropHandle(path);
    enqueue(async () => {
      dropHandle(path);
      try {
        const dir = await parentDir(path, false);
        await dir.removeEntry(path.split("/").pop());
      } catch (e) {
        /* already gone */
      }
    });
    return 0;
  },
  opfs_remove_dir(path) {
    for (const key of [...handles.keys()]) {
      if (key === path || key.startsWith(path + "/")) dropHandle(key);
    }
    enqueue(async () => {
      for (const key of [...handles.keys()]) {
        if (key === path || key.startsWith(path + "/")) dropHandle(key);
      }
      try {
        const dir = await parentDir(path, false);
        await dir.removeEntry(path.split("/").pop(), { recursive: true });
      } catch (e) {
        /* already gone */
      }
    });
    return 0;
  },
  opfs_exists_file(path) {
    return handles.has(path) ? 1 : 0;
  },
  opfs_list_dir(path) {
    const prefix = path ? path + "/" : "";
    const out = [];
    for (const key of handles.keys()) {
      if (!key.startsWith(prefix)) continue;
      const rest = key.slice(prefix.length);
      if (rest && !rest.includes("/")) out.push(rest);
    }
    return out;
  },
  opfs_log(msg) {
    log(msg);
  },
  opfs_now_ms() {
    return performance.now();
  },
  opfs_unix_ms() {
    return Date.now();
  },
};

// --- OPFS seeding: copy the served game directory into OPFS under game/ -----
async function seedGame() {
  const manifestResp = await fetch("game-manifest.json", { cache: "no-store" });
  if (!manifestResp.ok) throw new Error("fetch game-manifest.json failed: " + manifestResp.status);
  const manifest = await manifestResp.json();
  log("seeding " + manifest.files.length + " game files into OPFS (game/)");
  let written = 0;
  let skipped = 0;
  for (const file of manifest.files) {
    const opfsPath = "game/" + file.path;
    // Skip files already present with the same size.
    if (file.size >= 0) {
      try {
        const dir = await parentDir(opfsPath, false);
        const fh = await dir.getFileHandle(opfsPath.split("/").pop());
        const existing = await fh.getFile();
        if (existing.size === file.size) {
          skipped++;
          continue;
        }
      } catch (e) {
        /* missing: fetch below */
      }
    }
    const resp = await fetch("game/" + file.path.split("/").map(encodeURIComponent).join("/"), {
      cache: "no-store",
    });
    if (!resp.ok) throw new Error("fetch game file failed: " + file.path + " (" + resp.status + ")");
    const bytes = new Uint8Array(await resp.arrayBuffer());
    const dir = await parentDir(opfsPath, true);
    const fh = await dir.getFileHandle(opfsPath.split("/").pop(), { create: true });
    const ah = await fh.createSyncAccessHandle();
    ah.truncate(0);
    ah.write(bytes, { at: 0 });
    ah.flush();
    ah.close();
    written++;
  }
  log("seeded " + written + " files, skipped " + skipped + " unchanged");
}

async function walk(dir, prefix, files) {
  for await (const [name, handle] of dir.entries()) {
    const p = prefix ? prefix + "/" + name : name;
    if (handle.kind === "directory") {
      await walk(handle, p, files);
    } else {
      files.push(p);
    }
  }
}

async function start() {
  rootDir = await navigator.storage.getDirectory();
  await seedGame();

  // Pre-open sync access handles for every OPFS file (the engine reads
  // through them synchronously).
  const files = [];
  await walk(rootDir, "", files);
  for (const p of files) {
    try {
      await openSyncHandle(p, false);
    } catch (e) {
      log("skip " + p + ": " + e);
    }
  }
  log("pre-opened OPFS files: " + handles.size);

  await init();
  log("wasm module ready (wasm-bindgen web glue)");

  // WebGPU: async adapter/device creation; falls back to software rendering.
  const gpu = await engine.kirilume_web_init_gpu();
  post({ type: "gpu", enabled: gpu });

  const t0 = performance.now();
  const rc = engine.kirilume_web_boot();
  log("boot returned " + rc + " in " + (performance.now() - t0).toFixed(0) + " ms");
  if (rc !== 0) {
    releaseAllHandles();
    post({ type: "finished", rc, frames: 0, exited: false });
    return;
  }
  post({ type: "running" });

  let frames = 0;
  let lastTickLog = performance.now();
  let finished = false;
  const finish = (exited) => {
    if (finished) return;
    finished = true;
    pending.finally(() =>
      post({ type: "finished", rc: exited ? 0 : frames > 0 ? 0 : 3, frames, exited })
    );
  };

  try {
    while (!finished) {
      const r = await engine.kirilume_web_tick();
      if (r === 1) {
        const w = engine.kirilume_web_frame_w();
        const h = engine.kirilume_web_frame_h();
        const raw = engine.kirilume_web_take_frame();
        if (w > 0 && h > 0 && raw && raw.length === w * h * 4) {
          const img = new Uint8ClampedArray(raw.buffer, raw.byteOffset, raw.byteLength);
          frames++;
          postMessage({ type: "frame", w, h, buf: img }, [img.buffer]);
        }
      } else if (r === 2) {
        log("game requested exit after " + frames + " frames");
        finish(true);
        break;
      }
      const now = performance.now();
      if (now - t0 >= RUN_MS) {
        log("demo window elapsed: " + frames + " frames in " + (now - t0).toFixed(0) + " ms");
        finish(false);
        break;
      } else if (now - lastTickLog > 1000) {
        lastTickLog = now;
        post({ type: "status", line: "running: " + frames + " frames, " + (now - t0).toFixed(0) + " ms" });
      }
      await new Promise((res) => setTimeout(res, TICK_MS));
    }
  } catch (e) {
    post({ type: "error", message: String(e) + "\n" + (e.stack || "") });
  }
}

let started = false;
self.onmessage = (ev) => {
  const m = ev.data;
  if (!m) return;
  if (m.type === "start") {
    if (started) return;
    started = true;
    start().catch((e) =>
      post({ type: "error", message: String(e) + "\n" + (e.stack || "") })
    );
  } else if (m.type === "click") {
    engine.kirilume_web_click(m.x, m.y);
    log("click at " + m.x + "," + m.y);
  }
};
