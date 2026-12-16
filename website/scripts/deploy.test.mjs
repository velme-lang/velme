import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { bootstrapHashes, checkHeaders } from "./headers.mjs";
import { liveRelease } from "./live-release.mjs";
import { addLinks, pinnedRelease } from "./playground.mjs";

const digest = (body, format = "hex") => createHash("sha256").update(body).digest(format);

test("ac_rel_12 Pages rule limits and all inline scripts", () => {
  const template = readFileSync("static/_headers", "utf8");
  const hash = "'sha256-" + digest("boot()", "base64") + "'";
  const html = `<meta http-equiv="content-security-policy" content="script-src 'self' 'wasm-unsafe-eval' ${hash}"><script>boot()</script>`;
  const hashes = bootstrapHashes(html);
  const built = template.replace("; style-src", " " + hash + "; style-src");
  checkHeaders(built, hashes);
  assert.throws(() => bootstrapHashes(html + "<script>other()</script>"), /blocked/);
  // P8e review 10. Only an actual src attribute makes a script external.
  for (const attrs of ['data-src="x"', 'title=" src=x"', "data-x='a > b src=x'"]) {
    assert.throws(() => bootstrapHashes(html + `<script ${attrs}>x()</script>`), /blocked/);
  }
  assert.deepEqual(bootstrapHashes(html + '<script title=">" SRC = "/app.js"></script>'), hashes);
  assert.throws(() => bootstrapHashes(html + "<style>boot()</style>"), /inline style blocked/);
  assert.throws(() => bootstrapHashes(""), /missing/);
  assert.throws(() => checkHeaders(template, hashes));
  assert.throws(() => checkHeaders(built.repeat(51), hashes), /rule count/);
  assert.throws(() => checkHeaders(built.replace("/*", "/".repeat(2001)), hashes), /rule length/);
  assert.throws(() => checkHeaders(built.replace("/*", "/*\n  Content-Security-Policy: x"), hashes), /duplicate/);
  assert.throws(() => checkHeaders(built.replace("nosniff", "invalid"), hashes));
  assert.throws(() => checkHeaders(built.replace("! Cache-Control", "Cache-Control: no-cache"), hashes));
});

const id = digest("wasm");
const controller = "assets/controller-1.js";
const manifest = JSON.stringify({ release_id: id, controller, sha256: {
  [controller]: digest("controller"), "velme_web_bg.wasm": id
}});
const bootstrap = bytes => `<!doctype html><html lang="en"><head>
  <meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Velme Playground</title>
  <script type="module" crossorigin integrity="sha256-${digest("controller", "base64")}" data-manifest-sha256="${digest(bytes)}" src="/${controller}"></script></head><body></body></html>`;
const serve = (html, bytes) => async (url, options) => {
  assert(options.signal && options.redirect === "error");
  assert.equal(new URL(url).origin, "https://play.velme.dev");
  return url.endsWith("/") ? new Response(html) : new Response(bytes, {status: bytes ? 200 : 404});
};

const pins = JSON.parse(readFileSync("../tests/browser/gallery.json", "utf8"));
const sources = pins.map(card => card.source).filter(source => source.startsWith("examples/professional/"));

async function checkPages(result, expected) {
  assert.equal(sources.length, 3);
  assert.deepEqual(result.pending, expected);
  for (const source of sources) {
    const path = "/src/routes/" + source.replace("professional/", "").replace(".velme", "/+page.md");
    const { code } = await addLinks(readFileSync("." + path, "utf8"), path, result);
    const pending = expected.includes(source);
    assert.deepEqual(code.match(/^This example arrives in the playground with the next release\.$/gm) ?? [],
      pending ? ["This example arrives in the playground with the next release."] : []);
    assert.deepEqual(code.match(/\[Open in playground\]\([^)]+\)/g) ?? [],
      pending ? [] : [`[Open in playground](https://play.velme.dev/#gallery=${encodeURIComponent(source)})`]);
  }
}

test("ac_rel_11 gate-p8 arch 1: unchanged WASM only links matching professional cards", async () => {
  async function check(gallery, expected) {
    const bytes = JSON.stringify({ ...JSON.parse(manifest), gallery });
    const html = bootstrap(bytes);
    const record = { sha256: { "index.html": digest(html), "manifest.json": digest(bytes) } };
    for (const publication of [undefined, record]) {
      const result = await liveRelease(serve(html, bytes), publication);
      assert.equal(result.release, id);
      await checkPages(result, expected);
    }
  }
  await check(pins, []);
  for (const source of sources) {
    await check(pins.filter(card => card.source !== source), [source]);
    for (const change of [
      card => { card.input = { ...card.input, extra: 1 }; },
      card => { card.goal += "Changed"; },
      card => { card.lock += ".other"; },
      card => { card.sha256[source] = digest("changed program"); },
      card => { card.sha256[card.lock] = digest("changed lock"); },
      card => {
        const artifact = Object.keys(card.sha256).find(key => key.includes("/.velme/artifacts/"));
        assert(artifact);
        card.sha256[artifact] = digest("changed artifact");
      }
    ]) {
      const gallery = structuredClone(pins);
      change(gallery.find(card => card.source === source));
      await check(gallery, [source]);
    }
  }
});

test("only an absent playground can use the committed pin", async () => {
  const dns = code => async () => { throw new TypeError("fetch", { cause: { code } }); };
  const missing = async () => new Response("", {status: 404});
  // P8e review 9. A later outage must never put the committed pin back into production.
  for (const absent of [missing, dns("ENOTFOUND")]) {
    const result = await liveRelease(absent, undefined, "true");
    assert.equal(result.release, pinnedRelease);
    await checkPages(result, []);
    for (const disabled of [undefined, "false", "1"]) {
      await assert.rejects(liveRelease(absent, undefined, disabled), /unavailable|fetch/);
    }
    await assert.rejects(liveRelease(absent, {}, "true"));
  }
  await assert.rejects(liveRelease(dns("ECONNRESET")));
  await assert.rejects(liveRelease(async () => new Response("", {status: 500})));
  await assert.rejects(liveRelease(async () => new Response("<html>")), /one pinned/);
});

test("live pin verifies bootstrap, manifest bytes, controller and WASM identity", async () => {
  const page = bootstrap(manifest);
  const record = {sha256: {"index.html": digest(page), "manifest.json": digest(manifest)}};
  assert.equal((await liveRelease(serve(page, manifest), record)).release, id);
  assert.equal((await liveRelease(serve(page, manifest))).release, id);
  // P8e review 7. A comment, inert script or title text cannot load the controller.
  for (const fake of [
    page.replace("<script", "<!-- <script").replace("</script>", "</script> -->"),
    page.replace(` src="/${controller}"`, ` title=' src="/${controller}"'`),
    page.replace('type="module"', 'type="application/json"'),
    page.replace(' crossorigin', ' title="ignored" crossorigin src="/wrong.js"')
  ]) await assert.rejects(liveRelease(serve(fake, manifest)), /one pinned/);
  await assert.rejects(liveRelease(serve(page + "<script></script>", manifest)), /one pinned/);
  await assert.rejects(liveRelease(serve(page.replace("data-manifest-", "data-unknown-"), manifest)), /manifest pin/);
  await assert.rejects(liveRelease(serve(page + " ", manifest), record), /unexpected live/);
  await assert.rejects(liveRelease(serve(page, null)), /missing deployment/);
  await assert.rejects(liveRelease(serve(page, manifest + " ")), /manifest digest/);
  await assert.rejects(liveRelease(serve(page.replace("sha256-", "sha384-"), manifest)), /controller digest/);
  for (const bad of ["{", "{}", manifest.replace(id, digest("other")), manifest.replaceAll(id, "bad")]) {
    await assert.rejects(liveRelease(serve(bootstrap(bad), bad)));
  }
});
