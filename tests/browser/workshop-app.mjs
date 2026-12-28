// AC-EMB-19. Serve the production files with the local server's actual response headers.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { chromium } from "playwright-core";
import { workshopFixture } from "./workshop-native.mjs";
import { serve } from "../../apps/workshop/scripts/serve.mjs";

const watchdog = setTimeout(() => { console.error("Workshop browser deadline"); process.exit(1); }, 60_000);
const [dir, cli] = process.argv.slice(2);
const read = name => readFile(join(dir, name));
const snapshot = "program/snapshot.json";
const pageCsp = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; worker-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'";
const workerCsp = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'none'; worker-src 'none'";
const digest = bytes => createHash("sha256").update(bytes).digest("hex");
const original = await read(snapshot);
const app = (await read("app.js")).toString();
const manifest = JSON.parse(await read("manifest.json"));
const runtimeDir = Object.keys(manifest).find(file => file.endsWith("/pure-worker.mjs")).split("/").slice(0, -1).join("/");
const wasm = runtimeDir + "/velme_web_bg.wasm";
const worker = "/" + runtimeDir + "/pure-worker.mjs";
const server = await serve(dir);
const origin = "http://127.0.0.1:" + server.address().port;
const requests = [];
server.on("request", req => {
  requests.push({ url: req.url, method: req.method, headers: req.headers });
});

async function instrument(browser, overrides = {}) {
  const page = await browser.newPage();
  page.setDefaultTimeout(5000);
  const errors = [], outside = [];
  page.on("pageerror", e => errors.push(e.message));
  page.on("console", m => { if (m.type() === "error") errors.push(m.text()); });
  page.context().on("request", r => { if (new URL(r.url()).origin !== origin) outside.push(r.url()); });
  for (const [path, body] of Object.entries(overrides)) {
    await page.route(origin + "/" + path, async route => {
      const response = await route.fetch({ timeout: 5000 });
      await route.fulfill({ response, body });
    });
  }
  await page.addInitScript(() => {
    window.writes = [];
    for (const [target, method] of [
      [Storage.prototype, "setItem"], [IDBFactory.prototype, "open"], [CacheStorage.prototype, "open"],
    ]) {
      const original = target[method];
      target[method] = function (...args) {
        window.writes.push(target.constructor.name + "." + method);
        return original.apply(this, args);
      };
    }
    const cookie = Object.getOwnPropertyDescriptor(Document.prototype, "cookie");
    Object.defineProperty(Document.prototype, "cookie", {
      ...cookie,
      set(value) {
        window.writes.push("document.cookie");
        cookie.set.call(this, value);
      },
    });
    window.operations = [];
    window.violations = [];
    document.addEventListener("securitypolicyviolation", e => window.violations.push(e.blockedURI));
    const post = Worker.prototype.postMessage;
    Worker.prototype.postMessage = function (message, transfer) {
      window.operations.push(message.operation);
      if (message.operation === "call" && window.stopNext) {
        window.stopNext = false;
        this.terminate();
        return;
      }
      return post.call(this, message, transfer);
    };
  });
  async function clean() {
    assert.deepEqual(await page.evaluate(() => window.writes), [], "storage writes");
    assert.deepEqual(outside, []);
    assert.deepEqual(errors, []);
    assert.deepEqual(await page.evaluate(() => window.violations), []);
    assert.deepEqual(await page.evaluate(async () => [
      localStorage.length, sessionStorage.length, document.cookie, await indexedDB.databases(), await caches.keys(),
    ]), [0, 0, "", [], []]);
  }
  return { page, clean, errors };
}

async function smoke(browser) {
  const { page, clean } = await instrument(browser);
  const heading = name => page.getByRole("heading", { name, exact: true }).waitFor();
  const press = name => page.getByRole("button", { name, exact: true }).click();
  const choose = name => page.getByLabel(name, { exact: true }).check();
  const next = () => press("Continue");
  const start = performance.now();
  const headers = new Map();
  page.context().on("response", r => headers.set(new URL(r.url()).pathname, r.headers()));
  await page.goto(origin);
  await heading("Attendance");
  const loaded = performance.now();
  assert.deepEqual(requests.map(({ url }) => url === "/" ? "index.html" : url.slice(1)).sort(), Object.keys(manifest).sort());
  for (const { url } of requests) {
    const res = headers.get(url);
    assert.ok(res, url);
    assert.equal(res["content-security-policy"], url === worker ? workerCsp : pageCsp);
    assert.equal(res["x-content-type-options"], "nosniff");
    const reusable = /^\/runtime\/[0-9a-f]{64}\/(pure-worker\.mjs|velme_web\.js)$/.test(url);
    assert.equal(res["cache-control"], reusable ? "private, max-age=3600" : "no-cache",
      "p15c review 5 revalidate unversioned assets " + url);
  }
  requests.length = 0;
  const name = page.getByLabel("Your name");
  // p15c review 6 repeated errors must update the same live region.
  await page.getByRole("status").evaluate(region => {
    window.announcements = [];
    new MutationObserver(() => window.announcements.push(region.textContent))
      .observe(region, { childList: true, subtree: true, characterData: true });
  });
  async function announced(message, count) {
    await page.waitForFunction(([text, n]) => window.announcements.filter(v => v === text).length >= n,
      [message, count]).catch(error => {
      throw new Error("p15c review 6 missing announcement " + count + " for " + message, { cause: error });
    });
    assert.equal(await page.evaluate(text => window.announcements.filter(v => v === text).length, message), count);
  }
  for (const [value, message] of [
    ["", "Enter your name to continue."], ["x".repeat(81), "Enter 80 characters or fewer."],
  ]) {
    await name.fill(value);
    for (const count of [1, 2]) {
      await name.press("Enter");
      await announced(message, count);
      assert.equal(await page.locator("#error-name").innerText(), message);
    }
  }
  await name.fill("  Ada  ");
  await choose("In person");
  const step = performance.now();
  await next();
  await heading("Equipment");
  console.log(`Workshop info only: load ${Math.round(loaded - start)} ms, step ${Math.round(performance.now() - step)} ms`);
  await choose("Borrow a kit");
  await next();
  await heading("Team");
  await choose("Join a team");
  const team = page.getByLabel("Team name");
  const typed = "  <Blue>  ";
  await team.fill(typed);
  const calls = () => page.evaluate(() => window.operations);
  assert.deepEqual(await calls(), ["hello", "load", "call", "call", "call", "call"]);
  for (const count of [1, 2]) {
    const prior = await calls();
    await page.evaluate(() => { window.stopNext = true; });
    await next();
    await announced("We couldn't change steps. Your answers are still here. Try again.", count);
    assert.equal(await team.inputValue(), typed);
    assert.equal(await page.locator("h1").innerText(), "Team");
    assert.deepEqual((await calls()).slice(prior.length), count === 1 ? ["call"] : ["hello", "load", "call"]);
  }
  const before = await calls();
  await next();
  await heading("Review");
  assert.deepEqual((await calls()).slice(before.length), ["hello", "load", "call"]);
  assert.deepEqual(await page.locator("dd").allTextContents(), ["Ada", "In person", "Borrow a kit", "Join a team", "<Blue>"]);
  await press("Back");
  await heading("Team");
  assert.equal(await team.inputValue(), "<Blue>");
  await press("Start over");
  await heading("Attendance");
  assert.equal(await name.inputValue(), "");
  await name.fill("Eli");
  await choose("Online");
  await next();
  await heading("Team");
  await choose("Work solo");
  await next();
  await heading("Review");
  assert.deepEqual(await page.locator("dd").allTextContents(), ["Eli", "Online", "Work solo"]);
  await clean();
  assert.deepEqual(requests, [], "network after loading");

  // AC-EMB-19. A replacement Worker may need its versioned scripts again.
  await press("Start over");
  await heading("Attendance");
  const answer = "ColdCacheGuest";
  await name.fill(answer);
  await choose("Online");
  await page.evaluate(() => { window.stopNext = true; });
  await next();
  await announced("We couldn't change steps. Your answers are still here. Try again.", 3);
  assert.equal(await name.inputValue(), answer);
  assert.deepEqual(requests, [], "network before cold retry");
  const session = await page.context().newCDPSession(page);
  await session.send("Network.clearBrowserCache");
  await session.detach();
  const stopped = await calls();
  await next();
  await heading("Team");
  assert.deepEqual((await calls()).slice(stopped.length), ["hello", "load", "call"]);
  await clean();
  assert.ok(requests.length > 0, "cold retry did not refetch a worker script");
  for (const { url, method, headers } of requests) {
    assert.ok(url === worker || url === "/" + runtimeDir + "/velme_web.js", "unexpected cold retry request");
    assert.equal(method, "GET");
    assert.equal(headers["transfer-encoding"], undefined);
    assert.equal(headers["content-length"] ?? "0", "0");
    assert.ok(!JSON.stringify(headers).includes(answer), "answer in request headers");
  }
  await page.close();
  for (const path of ["manifest.json", "_headers", "absent.js"]) {
    const response = await fetch(origin + "/" + path, { signal: AbortSignal.timeout(5000) });
    assert.equal(response.status, 404, path);
  }
}

// Generate a real older surface with the StartOver goal absent. Its other records still construct.
async function otherBindings() {
  const folder = await mkdtemp(join(tmpdir(), "workshop-"));
  try {
    const data = JSON.parse(original);
    await mkdir(join(folder, ".velme/artifacts"), { recursive: true });
    await writeFile(join(folder, data.path), data.source.split("goal StartOver(")[0]);
    await writeFile(join(folder, "velme.lock"), data.lock.split("[[goal]]").slice(0, 3).join("[[goal]]"));
    for (const [id, bytes] of data.artifacts) {
      await writeFile(join(folder, ".velme/artifacts", id.replace(":", "-") + ".json"), bytes);
    }
    await writeFile(join(folder, "policy.json"), JSON.stringify({ roots: data.policy.roots.slice(0, 2) }));
    execFileSync(resolve(cli), ["bindings", data.path, "--policy", "policy.json", "--out", "."],
      { cwd: folder, timeout: 5000 });
    const module = await readFile(join(folder, "bindings.mjs"), "utf8");
    return module.replace("@velme/runtime/generated", "/" + runtimeDir + "/generated.mjs");
  } finally {
    await rm(folder, { recursive: true, force: true });
  }
}

async function refusal(browser, overrides, admittedToWorker) {
  const { page, clean } = await instrument(browser, overrides);
  await page.goto(origin);
  await page.getByText("We couldn't load the workshop form. Nothing was sent or saved.").waitFor();
  assert.deepEqual(await page.evaluate(() => window.operations), admittedToWorker ? ["hello", "load"] : []);
  assert.equal(await page.locator("form").count(), 0);
  const retry = page.getByRole("button", { name: "Try again" });
  assert.ok(await retry.isVisible());
  if (!admittedToWorker && !overrides["app.js"]) {
    await page.unrouteAll();
    await retry.click();
    await page.getByRole("heading", { name: "Attendance" }).waitFor();
  }
  await clean();
  await page.close();
}

async function checkUnknownFields(browser) {
  for (const field of ["policy", "snapshot"]) {
    const data = JSON.parse(original);
    const target = field === "policy" ? data.policy : data;
    target.events = [];
    const changed = JSON.stringify(data);
    const bundle = app.replace(digest(original), digest(changed));
    assert.notEqual(bundle, app);
    try {
      await refusal(browser, { [snapshot]: changed, "app.js": bundle }, false);
    } catch (error) {
      throw new Error("p15c review 4 refuse unknown " + field + " fields", { cause: error });
    }
  }
}

async function ac_emb_19_changed_record_startup_retry(browser) {
  const path = "program/bindings.mjs";
  const source = (await read(path)).toString();
  const changed = source.replace("const api = defineBindings(bindings);", `
    const table = JSON.parse(bindings.body);
    table[7].find(([name]) => name === "Registration")[2].push(["required", "Text"]);
    bindings.body = JSON.stringify(table);
    const generated = defineBindings(bindings);
    window.initializations = 0;
    const api = { ...generated, c_526567697374726174696f6e(input) {
      window.initializations++;
      return generated.c_526567697374726174696f6e(input);
    } };`);
  assert.notEqual(changed, source);
  const { page, clean } = await instrument(browser, { [path]: changed });
  await page.goto(origin);
  const retry = page.getByRole("button", { name: "Try again" });
  async function failed(attempt) {
    const message = "We couldn't load the workshop form. Nothing was sent or saved.";
    await page.getByRole("alert").filter({ hasText: message }).waitFor();
    assert.equal(await page.evaluate(() => window.initializations), attempt);
    assert.ok(await retry.isVisible());
    assert.deepEqual(await page.evaluate(() => window.operations), []);
    assert.equal(await page.locator("form").count(), 0);
    await clean();
  }
  await failed(1);
  // The ES module stays in this document's module map even after the server is fixed.
  await page.unrouteAll();
  await retry.click();
  await failed(2);
  await page.close();
}

async function controls(browser) {
  await ac_emb_19_changed_record_startup_retry(browser);
  await checkUnknownFields(browser);
  const { routes: _routes, ...expected } = await workshopFixture();
  assert.deepEqual(JSON.parse(original), expected);
  for (const file of [snapshot, wasm]) {
    const bytes = await read(file);
    assert.ok(app.includes(digest(bytes)), file);
    // Keep the snapshot valid so a parse error cannot pass the digest control.
    const offset = file === snapshot ? bytes.indexOf("Workshop sign-up") : bytes.length - 1;
    assert.ok(offset >= 0);
    bytes[offset] ^= 1;
    if (file === snapshot) JSON.parse(bytes);
    await refusal(browser, { [file]: bytes }, false);
  }
  for (const mutate of [
    data => { data.lock = data.lock.replace(/signature\s*= "b3:[0-9a-f]{64}"/, 'signature = "b3:' + "0".repeat(64) + '"'); },
    data => { data.artifacts.pop(); },
    data => { data.policy.roots.pop(); },
  ]) {
    const data = JSON.parse(original);
    mutate(data);
    const changed = JSON.stringify(data);
    const bundle = app.replace(digest(original), digest(changed));
    assert.notEqual(bundle, app);
    await refusal(browser, { [snapshot]: changed, "app.js": bundle }, true);
  }
  await refusal(browser, { "program/bindings.mjs": await otherBindings() }, true);

  const html = (await read("index.html")) + "<script>window.ran = true</script>";
  const { page, errors } = await instrument(browser, { "": html });
  await page.goto(origin);
  await page.getByRole("heading", { name: "Attendance" }).waitFor();
  await page.waitForFunction(() => window.violations.includes("inline"));
  assert.equal(await page.evaluate(() => window.ran), undefined);
  assert.ok(errors.some(message => message.includes("Content Security Policy")));
  await page.close();
}

try {
  const browser = await chromium.launch({ headless: true });
  try {
    await smoke(browser);
    await controls(browser);
  } finally {
    await browser.close();
  }
  console.log("Workshop routes, recovery, integrity and CSP passed.");
} finally {
  server.close();
  server.closeAllConnections();
  clearTimeout(watchdog);
}
