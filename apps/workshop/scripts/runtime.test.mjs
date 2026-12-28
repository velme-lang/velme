import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFile, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { workshopSnapshot } from "./program.mjs";

const run = args => spawnSync(process.execPath, args, { encoding: "utf8", timeout: 10_000, killSignal: "SIGKILL" });

async function fixture(t) {
  const stage = await mkdtemp(join(tmpdir(), "workshop-runtime-"));
  const dist = join(stage, "dist");
  const build = ["scripts/build.mjs", stage, dist];
  t.after(() => rm(stage, { recursive: true, force: true }));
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
  return { stage, dist, build, modules, wasm, sha256, manifest };
}

test("ac_emb_19_nonempty_output", async t => {
  const { dist, build } = await fixture(t);
  await mkdir(dist);
  const sentinel = join(dist, "app.js");
  await writeFile(sentinel, "keep");
  const result = run(build);
  assert.equal(result.status, 1, result.stderr);
  assert.match(result.stderr, /output directory must be empty/);
  assert.deepEqual(await readdir(dist), ["app.js"]);
  assert.equal(await readFile(sentinel, "utf8"), "keep");
});

test("ac_emb_19_locked_artifacts", async t => {
  const project = await mkdtemp(join(tmpdir(), "workshop-program-"));
  t.after(() => rm(project, { recursive: true, force: true }));
  const cache = join(project, ".velme/artifacts");
  await mkdir(cache, { recursive: true });
  const snapshot = await workshopSnapshot("../../examples/workshop");
  for (const file of [snapshot.path, "velme.lock", "policy.json"]) {
    await copyFile(join("../../examples/workshop", file), join(project, file));
  }
  const file = digest => join(cache, digest.replace(":", "-") + ".json");
  for (const [digest, body] of snapshot.artifacts) await writeFile(file(digest), body);
  await writeFile(file("b3:" + "0".repeat(64)), "{}");
  assert.equal(JSON.stringify(await workshopSnapshot(project)), JSON.stringify(snapshot));
  const [[missing]] = snapshot.artifacts;
  await rm(file(missing));
  await assert.rejects(workshopSnapshot(project), new RegExp(missing));
});

test("ac_emb_20_stale_stage_and_dist", async t => {
  const { stage, dist, build, modules, wasm, sha256, manifest } = await fixture(t);
  const gate = ["../../tests/browser/workshop-gate.mjs", dist, stage];
  function refused(args, file) {
    const result = run(args);
    assert.equal(result.status, 1, "expected rejection of stale " + file);
    assert.ok(result.stderr.includes(file), result.stderr);
    assert.match(result.stderr, /cargo test --locked -p xtask --test browser_gates ac_emb_20_workshop_browser_gate/);
  }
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
});
