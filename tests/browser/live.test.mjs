import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtemp, mkdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { keylessPreflight } from "./collect-evidence.mjs";
import { checkPlayground, checkSite, probe } from "./live.mjs";
import { siteHeaders } from "../../website/scripts/headers.mjs";
import { playground } from "../../website/src/lib/playground.js";

const hash = text => createHash("sha256").update(text).digest("hex");
const target = { url: "https://provider.invalid/api", headers: ["authorization", "content-type"] };
const cors = {
  "Access-Control-Allow-Origin": playground, "Access-Control-Allow-Methods": "POST",
  "Access-Control-Allow-Headers": "Authorization, Content-Type"
};

test("keyless preflight checks the real origin, method and every header without a POST", async () => {
  let count = 0;
  await keylessPreflight(playground, [target, target], async (url, options) => {
    count++;
    assert.equal(url, target.url);
    assert.equal(options.method, "OPTIONS");
    assert.deepEqual(options.headers, { Origin: playground, "Access-Control-Request-Method": "POST",
      "Access-Control-Request-Headers": "authorization,content-type" });
    return new Response(null, {status: 204, headers: cors});
  });
  assert.equal(count, 1);
  await assert.rejects(keylessPreflight(playground, []), /no preflight targets/);
  // P8e review 8. POST is safelisted even without an explicit methods grant.
  for (const methods of [null, "GET"]) {
    const headers = new Headers(cors);
    if (methods) headers.set("Access-Control-Allow-Methods", methods);
    else headers.delete("Access-Control-Allow-Methods");
    await keylessPreflight(playground, [target], async () => new Response(null, {headers}));
  }
  for (const field of ["Access-Control-Allow-Origin", "Access-Control-Allow-Headers"]) {
    const headers = { ...cors, [field]: field.endsWith("Headers") ? "*" : "wrong" };
    await assert.rejects(keylessPreflight(playground, [target], async () => new Response(null, {headers})));
  }
});

test("live checks fail closed on empty, stale, redirected or wrongly served bytes", async () => {
  const expected = siteHeaders(["'sha256-abc'"]);
  const run = (body, headers = expected, status = 200) =>
    probe("https://velme.dev/", expected, hash("home"), 200, async () => new Response(body, {status, headers}));
  await run("home");
  await assert.rejects(run(""), /empty/);
  await assert.rejects(run("old"), /unexpected bytes/);
  await assert.rejects(run("home", expected, 302));
  for (const key of Object.keys(expected)) await assert.rejects(run("home", {...expected, [key]: "other"}));
});

test("both origins use the gated paths and policies, including evidence and the missing path", async t => {
  const dir = await mkdtemp(join(tmpdir(), "velme-live-"));
  t.after(() => rm(dir, {recursive: true, force: true}));
  const id = hash("wasm");
  const worker = "worker-" + id + ".mjs";
  const state = "state-worker-" + id + ".mjs";
  const base = "releases/" + id + "/";
  const extra = "assets/editor.js";
  const immutable = ["assets/controller.js", extra, base + worker, base + state, base + "velme_web_bg.wasm"];
  const rules = ["/*", "  Cache-Control: no-cache", "  X-Content-Type-Options: nosniff",
    "  Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; img-src 'self'; worker-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'"];
  for (const path of immutable) {
    rules.push("/" + path, "  ! Cache-Control", "  Cache-Control: public, max-age=31536000, immutable");
    if (path.endsWith(".mjs")) rules.push("  ! Content-Security-Policy",
      "  Content-Security-Policy: default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'none'; worker-src 'none'");
  }
  const files = { "_headers": rules.join("\n") + "\n", "404.html": "missing", "evidence.json": "{}" };
  for (const path of immutable) files[path] = "wasm";
  const sha256 = Object.fromEntries(Object.entries(files).map(([path, bytes]) => [path, hash(bytes)]));
  const manifest = { release_id: id, controller: immutable[0], sha256: { ...sha256, "worker.mjs": id, "state-worker.mjs": id }};
  files["manifest.json"] = JSON.stringify(manifest);
  files["index.html"] = "page";
  for (const [path, bytes] of Object.entries(files)) {
    await mkdir(join(dir, "site", path, ".."), { recursive: true });
    await writeFile(join(dir, "site", path), bytes);
    sha256[path] = hash(bytes);
  }
  await writeFile(join(dir, "manifest.json"), JSON.stringify({sha256}));
  await writeFile(join(dir, "size.json"), JSON.stringify({preflight_targets: [target]}));
  const { readSite } = await import("./pages.mjs");
  const site = await readSite(join(dir, "site"));
  const seen = [];
  const providerRequests = [];
  const serve = missing => async (url, options) => {
    if (url === target.url) {
      providerRequests.push([options.method, options.headers.Origin]);
      return new Response(null, {headers: cors});
    }
    assert.equal(new URL(url).origin, playground);
    const path = new URL(url).pathname;
    seen.push(path);
    const body = files[path === "/404" ? "404.html" : path.slice(1) || "index.html"];
    const headers = site.rules.get(path) ?? site.rules.get("/");
    return new Response(body ?? missing, {status: body ? 200 : 404,
      headers: body || missingCache === null ? headers : {...headers, "cache-control": missingCache}});
  };
  let missingCache = "no-store";
  await checkPlayground(dir, serve(files["404.html"]));
  // P8e review 12. The integrated check must actually send one public-origin OPTIONS.
  assert.deepEqual(providerRequests, [["OPTIONS", "https://play.velme.dev"]]);
  assert.deepEqual(seen.sort(), ["/", "/404", "/manifest.json", ...immutable.map(p => "/" + p), "/evidence.json", "/missing-public-gate"].sort());
  // P8e round 2 finding 8. A non-entry asset must not escape the live probe.
  files[extra] = "changed";
  await assert.rejects(checkPlayground(dir, serve("missing")), /unexpected bytes.*editor/);
  files[extra] = "wasm";

  // P8e review 9. Matching headers alone cannot identify the deployed 404.
  await assert.rejects(checkPlayground(dir, serve("unrelated 404")), /unexpected bytes/);
  // Pages serves 404.html with cache-control: no-store, not the _headers value (seen live on play.velme.dev, D-320).
  missingCache = null;
  await assert.rejects(checkPlayground(dir, serve(files["404.html"])), /cache-control.*missing-public-gate/);

});

test("P8e round 2 finding 8 checks every document and immutable chunk, D-320 site 404", async t => {
  const dir = await mkdtemp(join(tmpdir(), "velme-docs-"));
  t.after(() => rm(dir, {recursive: true, force: true}));
  const asset = "_app/immutable/entry.js";
  const html = `<link href="./${asset}">`;
  await mkdir(join(dir, "_app/immutable"), {recursive: true});
  await writeFile(join(dir, asset), "entry");
  await writeFile(join(dir, "index.html"), html);
  await writeFile(join(dir, "_headers"), "'sha256-abc'");
  const pages = {"/": html, "/guide/": "guide", "/about": "about", ["/" + asset]: "entry", "/_app/immutable/chunk.js": "chunk"};
  await mkdir(join(dir, "guide"));
  await writeFile(join(dir, "guide/index.html"), pages["/guide/"]);
  await writeFile(join(dir, "about.html"), pages["/about"]);
  await writeFile(join(dir, "_app/immutable/chunk.js"), "chunk");
  pages["/404"] = pages["/missing-public-gate"] = "not found";
  await writeFile(join(dir, "404.html"), pages["/404"]);
  const docs = [];
  const serveDocs = (corrupt, missingStatus = 404) => async url => {
    const path = new URL(url).pathname;
    assert.equal(new URL(url).origin, "https://velme.dev");
    docs.push(path);
    return new Response(path === corrupt ? "changed" : pages[path], {
      status: path === "/missing-public-gate" ? missingStatus : 200,
      headers: path === "/missing-public-gate"
        ? {...siteHeaders(["'sha256-abc'"]), "cache-control": "no-store"}
        : siteHeaders(["'sha256-abc'"], path.startsWith("/_app/immutable/"))
    });
  };
  await checkSite(dir, serveDocs());
  assert.deepEqual(docs.sort(), Object.keys(pages).sort());
  await assert.rejects(checkSite(dir, serveDocs(null, 200)), /missing-public-gate/);
  for (const path of ["/missing-public-gate", "/guide/", "/_app/immutable/chunk.js"]) {
    await assert.rejects(checkSite(dir, serveDocs(path)), /unexpected bytes/);
  }
});

test("P8e round 2 finding 10 rejects added, modified or missing publication files before upload", async t => {
  const { checkPublication } = await import("./publication.mjs");
  const dir = await mkdtemp(join(tmpdir(), "velme-publication-"));
  t.after(() => rm(dir, {recursive: true, force: true}));
  const site = join(dir, "site");
  await mkdir(join(site, "assets"), {recursive: true});
  const sha256 = {"worker.mjs": hash("input")};
  for (const name of ["index.html", "404.html", "_headers", "manifest.json", "assets/editor.js"]) {
    sha256[name] = hash(name);
    await writeFile(join(site, name), name);
  }
  await writeFile(join(dir, "manifest.json"), JSON.stringify({sha256}));
  await checkPublication(dir);
  const extra = join(site, "unexpected");
  await writeFile(extra, "extra");
  await assert.rejects(checkPublication(dir), /unexpected public file unexpected/);
  await rm(extra);
  await writeFile(join(site, "assets/editor.js"), "changed");
  await assert.rejects(checkPublication(dir), /changed public file assets\/editor.js/);
  await rm(join(site, "assets/editor.js"));
  await assert.rejects(checkPublication(dir), /missing public files assets\/editor.js/);
});

test("live checks retry while a fresh Pages deployment propagates, then give up", async () => {
  const { untilLive } = await import("./live.mjs");
  const sleeps = [];
  const sleep = async ms => { sleeps.push(ms); };
  let calls = 0;
  const stale = async () => { if (++calls < 3) throw new Error("content-security-policy https://velme.dev/"); return "ok"; };
  assert.equal(await untilLive(stale, 5, 10, sleep), "ok");
  assert.equal(calls, 3);
  assert.deepEqual(sleeps, [10, 10]);
  calls = 0;
  await assert.rejects(untilLive(async () => { calls++; throw new Error("still stale"); }, 4, 10, sleep), /still stale/);
  assert.equal(calls, 4);
});

test("an immutable site file may carry an earlier deployment's script hashes, nothing else may differ", async t => {
  const { checkSite } = await import("./live.mjs");
  const dir = await mkdtemp(join(tmpdir(), "velme-docs-"));
  t.after(() => rm(dir, {recursive: true, force: true}));
  const asset = "_app/immutable/entry.js";
  await mkdir(join(dir, "_app/immutable"), {recursive: true});
  await writeFile(join(dir, asset), "entry");
  await writeFile(join(dir, "index.html"), "home");
  await writeFile(join(dir, "404.html"), "not found");
  await writeFile(join(dir, "_headers"), "'sha256-new'");
  const bodies = {"/": "home", "/404": "not found", "/missing-public-gate": "not found", ["/" + asset]: "entry"};
  const serve = assetHeaders => async url => {
    const path = new URL(url).pathname;
    const missing = path === "/missing-public-gate";
    const headers = path === "/" + asset ? assetHeaders
      : missing ? {...siteHeaders(["'sha256-new'"]), "cache-control": "no-store"} : siteHeaders(["'sha256-new'"]);
    return new Response(bodies[path], {status: missing ? 404 : 200, headers});
  };
  await checkSite(dir, serve(siteHeaders(["'sha256-old'"], true)));
  const loose = siteHeaders(["'sha256-new'"], true);
  loose["content-security-policy"] = loose["content-security-policy"].replace("default-src 'none'", "default-src *");
  await assert.rejects(checkSite(dir, serve(loose)), /content-security-policy/);
  const { "content-security-policy": _, ...none } = siteHeaders(["'sha256-new'"], true);
  await assert.rejects(checkSite(dir, serve(none)), /content-security-policy/);
  await assert.rejects(checkSite(dir, serve(siteHeaders(["'sha256-old'"]))), /cache-control/);
});
