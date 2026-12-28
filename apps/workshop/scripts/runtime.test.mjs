import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFile, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

test("ac_emb_20_stale_stage_and_dist", async () => {
  const stage = await mkdtemp(join(tmpdir(), "workshop-runtime-"));
  const dist = join(stage, "dist");
  const build = ["scripts/build.mjs", stage, dist];
  const gate = ["../../tests/browser/workshop-gate.mjs", dist, stage];
  const run = args => spawnSync(process.execPath, args, { encoding: "utf8", timeout: 10_000, killSignal: "SIGKILL" });
  function refused(args, file) {
    const result = run(args);
    assert.equal(result.status, 1, "expected rejection of stale " + file);
    assert.ok(result.stderr.includes(file), result.stderr);
    assert.match(result.stderr, /cargo test --locked -p xtask --test browser_gates ac_emb_20_workshop_browser_gate/);
  }
  try {
    const modules = ["index.mjs", "generated.mjs", "runtime.mjs", "pure-worker.mjs"];
    for (const file of modules) await copyFile(join("../../crates/velme-web", file), join(stage, file));
    const wasm = "velme_web_bg.wasm";
    const sha256 = {};
    for (const file of [wasm, "velme_web.js"]) {
      await writeFile(join(stage, file), file);
      sha256[file] = createHash("sha256").update(file).digest("hex");
    }
    const manifest = join(stage, "manifest.json");
    await writeFile(manifest, JSON.stringify({ sha256, release_id: sha256[wasm] }));
    const first = run(build);
    assert.equal(first.status, 0, first.stderr);
    for (const file of [wasm, "velme_web.js", ...modules, "manifest.json"]) {
      const path = join(stage, file);
      const original = await readFile(path);
      await writeFile(path, "stale");
      refused(build, file);
      await writeFile(path, original);
    }
    const files = JSON.parse(await readFile(join(dist, "manifest.json"), "utf8"));
    const worker = Object.keys(files).find(file => file.endsWith("/pure-worker.mjs"));
    await writeFile(join(dist, worker), "stale");
    refused(gate, worker);
    await copyFile(join(stage, "pure-worker.mjs"), join(dist, worker));
    // A valid second release still cannot certify a clean build from the first.
    await writeFile(join(stage, wasm), "other");
    sha256[wasm] = createHash("sha256").update("other").digest("hex");
    await writeFile(manifest, JSON.stringify({ sha256, release_id: sha256[wasm] }));
    refused(gate, "runtime/");
  } finally {
    await rm(stage, { recursive: true, force: true });
  }
});
