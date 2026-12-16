import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { playground } from "../src/lib/playground.js";
import { pinnedRelease, resolveRelease } from "./playground.mjs";

const sha256 = bytes => createHash("sha256").update(bytes).digest("hex");

// Match the release gate's Vite head and injected attributes, anchored before any inert markup.
function controllerScript(html) {
  const text = new TextDecoder("utf8", { fatal: true }).decode(html);
  const head = /^<!doctype html>\s*<html lang="en">\s*<head>\s*<meta charset="utf-8">\s*<meta name="viewport" content="width=device-width, initial-scale=1">\s*<title>Velme Playground<\/title>\s*/;
  const start = text.match(head)?.[0];
  const module = /^<script type="module" crossorigin integrity="([^"]+)" data-manifest-sha256="([a-f0-9]{64})" src="\/(assets\/controller-[\w-]+\.js)"><\/script>/;
  const script = start && text.slice(start.length).match(module);
  assert(script && text.match(/<script\b/gi)?.length === 1, "expected one pinned module with manifest pin");
  return { integrity: script[1], pin: script[2], path: script[3] };
}

export async function liveRelease(request = fetch, publication, bootstrap) {
  const get = path => request(playground + path, {
    signal: AbortSignal.timeout(10000), redirect: "error", cache: "no-store"
  });
  const page = await get("/").catch(error => {
    if (error.cause?.code !== "ENOTFOUND") throw error;
  });
  if (bootstrap === "true" && !publication && (!page || page.status === 404)) {
    console.warn("No playground yet (" + (page ? "404" : "DNS") + "), using committed pin " + pinnedRelease);
    return pinnedRelease;
  }
  assert.equal(page?.status, 200, "playground bootstrap unavailable");
  const html = Buffer.from(await page.arrayBuffer());
  const script = controllerScript(html);
  const response = await get("/manifest.json");
  assert.equal(response.status, 200, "missing deployment manifest");
  const bytes = Buffer.from(await response.arrayBuffer());
  assert.equal(sha256(bytes), script.pin, "deployment manifest digest");
  if (publication) {
    assert.equal(sha256(html), publication.sha256["index.html"], "unexpected live bootstrap");
    assert.equal(sha256(bytes), publication.sha256["manifest.json"], "unexpected live manifest");
  }
  const manifest = JSON.parse(new TextDecoder("utf8", { fatal: true }).decode(bytes));
  const id = manifest.release_id;
  assert.equal(typeof id, "string");
  assert.equal(id, manifest.sha256["velme_web_bg.wasm"], "release is not the WASM digest");
  const controller = manifest.controller;
  assert(typeof controller === "string" && controller && script.path === controller, "controller path mismatch");
  const integrity = Buffer.from(resolveRelease(manifest.sha256[controller] ?? ""), "hex").toString("base64");
  assert.equal(script.integrity, "sha256-" + integrity, "controller digest mismatch");
  return resolveRelease(id);
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const publication = process.argv[2] && JSON.parse(readFileSync(process.argv[2], "utf8"));
  console.log("VELME_PLAYGROUND_RELEASE=" + await liveRelease(fetch, publication, process.env.VELME_PLAYGROUND_BOOTSTRAP));
}
