import { createHash } from "node:crypto";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { chromium } from "playwright-core";

const [dir, native, stage, generation] = process.argv.slice(2);
const started = performance.now();
function expire(label, ms) {
  return setTimeout(() => {
    console.error(label + " deadline exceeded");
    process.exit(1);
  }, ms);
}
const watchdog = expire("parity", 180_000);
const assets = new Map();
const releaseAssets = ["velme_web_bg.wasm", "velme_web.js", "worker.mjs", "state-worker.mjs", "state-table.json", "shell-worker.mjs", "shell-table.json"];
if (stage) {
  const manifest = JSON.parse(await readFile(join(stage, "manifest.json"), "utf8"));
  for (const name of releaseAssets) {
    const bytes = await readFile(join(stage, name));
    const hash = createHash("sha256").update(bytes).digest("hex");
    assert.equal(hash, manifest.sha256[name], "release digest mismatch: " + name);
    assets.set(name, bytes);
  }
  assert.equal(manifest.release_id, manifest.sha256["velme_web_bg.wasm"]);
  assert.equal(manifest.release_id, process.env.VELME_BROWSER_RELEASE);
  process.env.VELME_GALLERY_ONLY = "1";
}
const fixture = spawnSync(native, ["--exact", "browser_adapter::parity::native_dossier"], {
  env: { ...process.env, VELME_DOSSIER: dir },
  encoding: "utf8", timeout: 30_000, killSignal: "SIGKILL",
});
assert.equal(fixture.status, 0, fixture.error?.message || fixture.stdout + fixture.stderr);
assert.match(fixture.stdout, /1 passed/);
const cases = JSON.parse(await readFile(join(dir, "cases.json"), "utf8"));
assert.ok(cases.length && new Set(cases.map(c => c.name)).size === cases.length);
const browser = await chromium.launch({ headless: true });
try {
  console.log("Chromium " + browser.version());
  assert.equal(browser.version(), "156.0.8078.4");
  const page = await browser.newPage();
  const glue = assets.get("velme_web.js") ?? await readFile(join(dir, "velme_web.js"));
  assets.set("velme_web-" + createHash("sha256").update(glue).digest("hex") + ".js", glue);
  const files = new Set([...releaseAssets, ...cases.map(c => c.name + ".frame")]);
  await page.route("**/*", async route => {
    const url = new URL(route.request().url());
    const file = url.pathname.slice(1);
    if (url.origin !== "http://localhost") return route.abort();
    const headers = {
      "Cross-Origin-Opener-Policy": "same-origin",
      "Cross-Origin-Embedder-Policy": "require-corp",
    };
    if (!file) return route.fulfill({ headers, contentType: "text/html", body: "<!doctype html>" });
    if (assets.has(file)) {
      const contentType = file.endsWith(".wasm") ? "application/wasm" : "text/javascript";
      return route.fulfill({ headers, contentType, body: assets.get(file) });
    }
    if (file === "controller.mjs" || file === "boundary.mjs") {
      return route.fulfill({ headers, contentType: "text/javascript", body: await readFile(new URL(file, import.meta.url)) });
    }
    if (!stage && file === "parity-worker.mjs") {
      return route.fulfill({ headers, contentType: "text/javascript", path: join(dir, file) });
    }
    if (!files.has(file)) return route.abort();
    if (file === "worker.mjs") return route.fulfill({ headers, contentType: "text/javascript", path: join(dir, file) });
    return route.fulfill({ path: join(dir, file) });
  });
  await page.goto("http://localhost/");
  const gallery = cases.find(c => c.name === "gallery");
  assert.ok(gallery);
  await page.evaluate(async ({ release, utc, seed }) => {
    const checks = await import("./boundary.mjs");
    if (release) await checks.p7b_g8_3_release_controls();
    else {
      await checks.p7b_g8_1_inspection(utc, seed);
      await checks.p7b_g8_4_publication(utc, seed);
      await checks.p7b_g8_5_bounded_frame(utc, seed);
    }
  }, { release: Boolean(stage), utc: gallery.utc, seed: gallery.seed });
  if (stage) {
    // Finding 1: the default runtime must reject the dossier-only live probe.
    const frame = await readFile(join(dir, "gallery.frame"));
    const end = 4 + frame.readUInt32LE();
    const header = JSON.parse(frame.subarray(4, end));
    assert.ok(!("probe" in header));
    const control = Buffer.from(JSON.stringify({ ...header, probe: { live: 1 } }));
    const size = Buffer.alloc(4);
    size.writeUInt32LE(control.length);
    assets.set("probe.frame", Buffer.concat([size, control, frame.subarray(end)]));
    await assert.rejects(page.evaluate(async input => {
      const controller = await import("./controller.mjs");
      return controller.run(input);
    }, { name: "probe", release: true }), /malformed_protocol/);
  }
  let published;
  for (const c of stage ? cases : [...cases, { ...gallery, cancel: true }]) {
    const { name, utc, seed, timeout, cancel } = c;
    const timer = expire(cancel ? "watchdog" : name, cancel ? 8_000 : 30_000);
    try {
      const result = await page.evaluate(async input => {
        const controller = await import("./controller.mjs");
        return input.cancel ? controller.watchdog(input) : controller.run(input);
      }, { name, utc, seed, timeout, cancel, release: Boolean(stage), expected: cancel ? gallery.adapter : undefined,
        changes: name === "read-back" ? published : undefined });
      assert.ok(result.report.length);
      assert.deepEqual(result.changes, c.changes);
      if (name === "snapshot") published = result.changes;
      if (cancel) assert.equal(result.report, gallery.adapter);
      else await writeFile(join(dir, name + ".actual"), result.report, { flag: "wx" });
    } catch (error) {
      throw Error(name + ": " + error);
    } finally {
      clearTimeout(timer);
    }
  }
} finally {
  await browser.close();
}
if (stage) {
  // Preserve the served buffers. The probe frame is never a release asset.
  for (const name of releaseAssets) {
    await writeFile(join(generation, name), assets.get(name), { flag: "wx" });
  }
}
clearTimeout(watchdog);
const elapsed = performance.now() - started;
assert.ok(elapsed < 180_000);
console.log("Parity process " + (elapsed / 1000).toFixed(2) + " s");
