import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFile, readdir } from "node:fs/promises";
import { pathToFileURL } from "node:url";
import { keylessPreflight } from "./collect-evidence.mjs";
import { readSite } from "./pages.mjs";
import { playground } from "../../website/src/lib/playground.js";
import { siteHeaders } from "../../website/scripts/headers.mjs";

const docs = "https://velme.dev";
const sha256 = bytes => createHash("sha256").update(bytes).digest("hex");

export function withoutHashes(policy) {
  return policy.replace(/ 'sha256-[A-Za-z0-9+/=]+'/g, "");
}

export async function probe(url, headers, digest, status = 200, request = fetch) {
  const response = await request(url, { redirect: "error", cache: "no-store", signal: AbortSignal.timeout(15000) });
  assert.equal(response.status, status, url);
  for (const [name, value] of Object.entries(headers)) {
    const actual = response.headers.get(name);
    if (typeof value === "function") assert(value(actual), name + " " + url + ": " + actual);
    else assert.equal(actual, value, name + " " + url);
  }
  const bytes = Buffer.from(await response.arrayBuffer());
  assert(bytes.length, "empty " + url);
  assert.equal(sha256(bytes), digest, "unexpected bytes " + url);
}

function canonical(path) {
  return path.replace(/\/index\.html$/, "/").replace(/\.html$/, "");
}

async function checkAll(paths, check) {
  const seen = new Set();
  for (const path of paths) {
    const url = canonical(path);
    assert(!seen.has(url), "duplicate canonical URL " + url);
    seen.add(url);
  }
  for (let i = 0; i < paths.length; i += 8) {
    await Promise.all(paths.slice(i, i + 8).map(path => check(path, canonical(path))));
  }
}

export async function checkSite(dir = "website/build", request = fetch) {
  const text = await readFile(dir + "/_headers", "utf8");
  const hashes = text.match(/'sha256-[\w+/=]+'/g);
  assert(hashes?.length, "missing script hashes");
  const files = await readdir(dir, {recursive: true, withFileTypes: true});
  const paths = files.filter(file => file.isFile())
    .map(file => (file.parentPath + "/" + file.name).slice(dir.length).replaceAll("\\", "/"))
    .filter(path => path.endsWith(".html") || path.startsWith("/_app/immutable/"));
  assert(paths.includes("/index.html"), "missing home");
  assert(paths.includes("/404.html"), "missing 404 page");
  assert(paths.some(path => path.startsWith("/_app/immutable/")), "no immutable site asset");
  await checkAll(paths, async (path, url) => {
    const immutable = path.startsWith("/_app/immutable/");
    const headers = siteHeaders(hashes, immutable);
    // An immutable file keeps its name across deployments, so an edge may still hold it with an earlier
    // deployment's script hashes. Those hashes govern documents only; every other directive must match.
    if (immutable) {
      const expected = withoutHashes(headers["content-security-policy"]);
      headers["content-security-policy"] = actual => actual !== null && withoutHashes(actual) === expected;
    }
    await probe(docs + url, headers, sha256(await readFile(dir + path)), 200, request);
  });
  // Pages answers its 404.html with cache-control: no-store, replacing the _headers value (seen live, D-320).
  await probe(docs + "/missing-public-gate", {...siteHeaders(hashes, false), "cache-control": "no-store"},
    sha256(await readFile(dir + "/404.html")), 404, request);
}

export async function checkPlayground(dir = "target/browser-release", request = fetch) {
  const site = await readSite(dir + "/site");
  const record = JSON.parse(await readFile(dir + "/manifest.json"));
  const sizes = JSON.parse(await readFile(dir + "/size.json"));
  await checkAll([...site.files.keys()], async (path, url) => {
    const headers = site.rules.get(path) ?? site.rules.get("/");
    await probe(playground + url, headers, record.sha256[path.slice(1)], 200, request);
  });
  // As on velme.dev, Pages answers 404.html with cache-control: no-store (seen live, D-320).
  await probe(playground + "/missing-public-gate", {...site.rules.get("/"), "cache-control": "no-store"},
    record.sha256["404.html"], 404, request);
  await keylessPreflight(playground, sizes.preflight_targets, request);
}

// A fresh Pages deployment takes a few seconds to reach every edge: the first probe after an upload
// can still see the previous deployment's bytes or headers. Retry the whole check, bounded.
export async function untilLive(check, attempts = 12, delay = 15000,
  sleep = ms => new Promise(resolve => setTimeout(resolve, ms))) {
  for (let attempt = 1; ; attempt++) {
    try {
      return await check();
    } catch (error) {
      if (attempt >= attempts) throw error;
      console.warn(`live check attempt ${attempt} of ${attempts} failed, retrying: ${error.message.split("\n")[0]}`);
      await sleep(delay);
    }
  }
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const timer = setTimeout(() => { console.error("live gate deadline"); process.exit(124); }, 240000);
  try {
    if (process.argv[2] === "--playground") await untilLive(() => checkPlayground());
    else {
      assert.equal(process.argv.length, 2, "unknown live gate");
      await untilLive(() => checkSite());
    }
    console.log("Live Pages checks passed");
  } finally {
    clearTimeout(timer);
  }
}
