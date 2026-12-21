// G8 emits a leading Pages catch-all and exact exceptions. Apply detachments in file order.
import assert from "node:assert/strict";
import { chromium } from "playwright-core";
import { createServer } from "node:http";
import { readFile, readdir } from "node:fs/promises";
import { join } from "node:path";
import { createHash } from "node:crypto";

const pagePolicyFor = (origins = []) => {
  const connect = ["'self'", ...origins].join(" ");
  return `default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; img-src 'self'; worker-src 'self'; connect-src ${connect}; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'`;
};
const workerPolicy = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'none'; worker-src 'none'";
const content = { html: "text/html", js: "text/javascript", mjs: "text/javascript", json: "application/json",
  wasm: "application/wasm", css: "text/css", txt: "text/plain" };

function evidencedOrigins(manifest) {
  const tuples = manifest?.providers?.tuples;
  if (!Array.isArray(tuples)) return [];
  const origins = new Set();
  for (const tuple of tuples) {
    if (typeof tuple?.url === "string") origins.add(new URL(tuple.url).origin);
  }
  return [...origins].sort();
}

export function parse(text, paths, worker, origins = []) {
  const pagePolicy = pagePolicyFor(origins);
  // Each Worker entry of the explicit entry set gets the Worker policy (D-305).
  const workers = [worker].flat();
  assert(text.endsWith("\n"));
  const blocks = text.slice(0, -1).split(/\n(?=\/)/);
  assert(blocks.length <= 100, "Pages rule count");
  const expected = new Set(paths);
  for (const name of ["/index.html", "/manifest.json", "/404.html"]) assert(expected.delete(name), name);
  const evidence = expected.delete("/evidence.json");
  for (const path of workers) assert(expected.has(path), "missing Worker " + path);
  const rules = new Map();
  for (const [index, block] of blocks.entries()) {
    assert(block.length + 1 <= 2000, "Pages rule length");
    const [path, ...lines] = block.split("\n");
    if (index === 0) assert.equal(path, "/*");
    else {
      assert.match(path, /^\/[\w.-]+(?:\/[\w.-]+)*$/);
      assert(expected.delete(path), "duplicate or unknown exception " + path);
    }
    const headers = { ...rules.get("/") };
    for (const line of lines) {
      const match = /^  (! )?(Cache-Control|Content-Security-Policy|X-Content-Type-Options)(?:: (.+))?$/.exec(line);
      assert(match, line);
      const [, detach, name, value] = match;
      const key = name.toLowerCase();
      if (detach) {
        assert(!value && headers[key], "invalid detachment " + line);
        delete headers[key];
      } else {
        assert(value, "missing header value");
        headers[key] = headers[key] ? headers[key] + ", " + value : value;
      }
    }
    assert.equal(headers["cache-control"], index === 0 ? "no-cache" : "public, max-age=31536000, immutable", "cache " + path);
    assert.equal(headers["content-security-policy"], workers.includes(path) ? workerPolicy : pagePolicy, "CSP " + path);
    assert.equal(headers["x-content-type-options"], "nosniff", "nosniff " + path);
    rules.set(index === 0 ? "/" : path, headers);
  }
  assert.equal(expected.size, 0, "missing immutable asset rules");
  if (evidence) rules.set("/evidence.json", rules.get("/"));
  rules.set("/manifest.json", rules.get("/"));
  return rules;
}

export async function readSite(dir) {
  const files = new Map();
  for (const name of await readdir(dir, { recursive: true, withFileTypes: true })) {
    if (name.isDirectory()) continue;
    assert(name.isFile());
    const path = join(name.parentPath, name.name);
    files.set(path.slice(dir.length).replaceAll("\\", "/"), await readFile(path));
  }
  const raw = files.get("/_headers").toString();
  files.delete("/_headers");
  const manifest = JSON.parse(files.get("/manifest.json"));
  const base = "/releases/" + manifest.release_id + "/";
  const worker = base + "worker-" + manifest.sha256["worker.mjs"] + ".mjs";
  const staged = name => manifest.sha256[name] && base + name.replace(".", "-" + manifest.sha256[name] + ".");
  const stateWorker = staged("state-worker.mjs");
  const shellWorker = staged("shell-worker.mjs");
  const shellTable = staged("shell-table.json");
  const stateTable = staged("state-table.json");
  const glue = base + "velme_web-" + manifest.sha256["velme_web.js"] + ".js";
  const wasm = base + "velme_web_bg.wasm";
  const origins = evidencedOrigins(manifest);
  const pagePolicy = pagePolicyFor(origins);
  const rules = parse(raw, files.keys(), [worker, stateWorker, shellWorker].filter(Boolean), origins);
  for (const [path, bytes] of [...files, ["/_headers", raw]]) {
    if (path !== "/manifest.json" && path !== "/index.html") {
      assert.equal(createHash("sha256").update(bytes).digest("hex"), manifest.sha256[path.slice(1)], path);
    }
  }
  return { files, rules, raw, worker, stateWorker, stateTable, shellWorker, shellTable, glue, wasm, manifest, pagePolicy, origins };
}

export async function serve(dir) {
  const site = await readSite(dir);
  const { files, rules } = site;
  const hits = [];
  const state = { unconfined: false, replace: new Map() };
  const server = createServer((req, res) => {
    const path = req.url;
    hits.push(path);
    if (path.startsWith("/probe")) {
      res.writeHead(200, { "content-type": "text/javascript" }).end("self.probed = true");
      return;
    }
    const headers = { ...(rules.get(path) ?? rules.get("/")) };
    if (state.unconfined) delete headers["content-security-policy"];
    if (path === "/index.html" || path === "/404.html") {
      res.writeHead(308, { ...headers, location: path === "/index.html" ? "/" : "/404" }).end();
      return;
    }
    const name = path === "/" ? "/index.html" : path === "/404" ? "/404.html" : path;
    const missing = !files.has(name);
    const file = missing ? "/404.html" : name;
    headers["content-type"] = content[file.split(".").at(-1)];
    res.writeHead(missing ? 404 : 200, headers).end(state.replace.get(file) ?? files.get(file));
  });
  server.on("upgrade", (req, socket) => { hits.push(req.url); socket.destroy(); });
  await new Promise((resolve, reject) => server.once("error", reject).listen(0, "127.0.0.1", resolve));
  return { server, ...site, state, hits,
    origin: "http://127.0.0.1:" + server.address().port };
}

export async function checkHeaders(page, site) {
  const response = await page.goto(site.origin);
  assert.equal(response.status(), 200);
  assert.equal(await response.headerValue("content-security-policy"), site.pagePolicy);
  for (const [path, headers] of site.rules) {
    const actual = await page.evaluate(async path => {
      const response = await fetch(path, { cache: "no-store", signal: AbortSignal.timeout(5000) });
      if (!response.ok) throw Error(path);
      await response.arrayBuffer();
      return Object.fromEntries(response.headers);
    }, path);
    for (const [name, value] of Object.entries(headers)) assert.equal(actual[name], value, name + " " + path);
  }
}

// Use the same probes without CSP first. A broken endpoint cannot prove confinement.
export async function probePage(page, site, blocked) {
  const start = site.hits.length;
  const result = await page.evaluate(async () => {
    const violations = [];
    document.addEventListener("securitypolicyviolation", e => violations.push(e.effectiveDirective));
    const script = document.createElement("script");
    script.textContent = "window.inlineRan = true";
    document.body.append(script);
    const markup = document.createElement("button");
    markup.setAttribute("onclick", "window.activeRan = true");
    document.body.append(markup);
    markup.click();
    const object = document.createElement("object");
    object.data = "/probe-object";
    document.body.append(object);
    const url = URL.createObjectURL(new Blob(["postMessage(1)"], { type: "text/javascript" }));
    const outside = location.origin.replace("127.0.0.1", "localhost") + "/probe-external";
    let external;
    try { new Worker(outside); } catch (error) { external = error.name; }
    let blob = false;
    const worker = new Worker(url);
    worker.onmessage = () => { blob = true; };
    await new Promise(resolve => setTimeout(resolve, 250));
    worker.terminate();
    URL.revokeObjectURL(url);
    return { external, inline: !!window.inlineRan, active: !!window.activeRan, blob, violations };
  });
  for (const name of ["inline", "active", "blob"]) assert.equal(result[name], !blocked, name);
  assert.equal(site.hits.slice(start).includes("/probe-object"), !blocked, "object");
  assert.equal(result.external, "SecurityError", "Chromium same-origin restriction");
  assert(!site.hits.slice(start).includes("/probe-external"), "external Worker");
  if (blocked) {
    for (const directive of ["script-src-elem", "script-src-attr", "object-src", "worker-src"]) {
      assert(result.violations.includes(directive), directive);
    }
  }
}

// Normally Chromium rejects a cross-origin Worker before consulting CSP. Isolate
// that restriction in a disposable browser limited to the two loopback URLs.
export async function probeExternal(site) {
  const requests = [];
  const remote = createServer((req, res) => {
    requests.push(req.url);
    res.writeHead(200, { "content-type": "text/javascript" }).end("postMessage('loaded')");
  });
  await new Promise((resolve, reject) => remote.once("error", reject).listen(0, "127.0.0.1", resolve));
  const url = "http://127.0.0.1:" + remote.address().port + "/probe-external";
  try {
    const browser = await chromium.launch({ args: ["--disable-web-security"] });
    try {
      for (const blocked of [false, true]) {
        site.state.unconfined = !blocked;
        const page = await browser.newPage();
        await page.route("**/*", route => [site.origin + "/", url].includes(route.request().url())
          ? route.continue() : route.abort());
        await page.goto(site.origin);
        const outcome = await page.evaluate(url => new Promise(resolve => {
          document.addEventListener("securitypolicyviolation", event => {
            if (event.effectiveDirective === "worker-src" && event.blockedURI === url) resolve("blocked");
          });
          const worker = new Worker(url);
          worker.onmessage = event => resolve(event.data);
          setTimeout(() => resolve("no evidence"), 3000);
        }), url);
        assert.equal(outcome, blocked ? "blocked" : "loaded", url);
        assert.deepEqual(requests.splice(0), blocked ? [] : ["/probe-external"]);
        await page.close();
      }
    } finally {
      await browser.close();
    }
  } finally {
    site.state.unconfined = false;
    remote.close();
  }
}

export async function probeWorker(worker, site, blocked, classic = false) {
  const start = site.hits.length;
  const result = await worker.evaluate(async () => {
    const violations = [];
    self.addEventListener("securitypolicyviolation", e => violations.push(e.effectiveDirective));
    let fetched = false, imported = false;
    try { fetched = (await fetch("/probe-fetch", { signal: AbortSignal.timeout(2000) })).ok; } catch {}
    try { importScripts("/probe-import"); imported = self.probed; } catch {}
    const socket = new WebSocket(location.origin.replace("http:", "ws:") + "/probe-socket");
    const nested = new Worker("/probe-nested");
    await new Promise(resolve => setTimeout(resolve, 250));
    socket.close();
    nested.terminate();
    return { fetched, imported, violations };
  });
  const hits = site.hits.slice(start);
  assert.equal(result.fetched, !blocked, "Worker fetch");
  assert.equal(result.imported, classic && !blocked, "Worker importScripts");
  for (const op of ["fetch", "socket", "nested", "import"]) {
    assert.equal(hits.includes("/probe-" + op), !blocked && (classic || op !== "import"), op);
  }
  if (blocked) {
    assert.deepEqual(hits, [], "Worker egress");
    assert.equal(result.violations.filter(v => v === "connect-src").length, 2);
    assert(result.violations.includes("worker-src"));
  }
}

// D-310: Build approval and paste start spend a grant minted during a real user gesture. A gate that drives the
// controller directly clicks a probe button whose handler mints `count` grants into `window.__grants`, as the page's
// own Approve and Paste buttons do.
export async function grants(page, count = 1) {
  await page.evaluate(count => {
    const button = document.body.appendChild(document.createElement("button"));
    button.id = "grant-probe";
    button.textContent = "grant probe";
    button.style.cssText = "position:fixed;top:0;left:0;z-index:2147483647";
    button.addEventListener("click", () => {
      window.__grants = Array.from({ length: count }, () => window.velme.grant());
      button.remove();
    }, { once: true });
  }, count);
  await page.locator("#grant-probe").click();
  const minted = await page.evaluate(() => window.__grants.filter(Boolean).length);
  if (minted !== count) throw Error("the probe click minted " + minted + " of " + count + " grants");
}
