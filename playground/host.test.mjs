import assert from "node:assert/strict";
import test, { mock } from "node:test";
import { get } from "svelte/store";
import { sharedBinding } from "./binding.ts";
import { host } from "./host.ts";

// A fake controller: only what host() and startDemo touch.
function fake(stateHost) {
  return { onReplacement() {}, onKeyChange() {}, cancel() {}, stateHost };
}
const port = () => ({ running: false, starts: 0, terminations: 0,
  async start() { this.starts++; this.running = true; }, terminate() { this.terminations++; this.running = false; },
  step: () => new Promise(() => {}) });
const demo = { id: "cart", file: "cart.velme", initial: '{"lines":[],"selected":""}', kinds: ["add"], catalog: [], targets: [],
  source: "", lock: "", artifacts: [], goal: "CartAdd", input: "{}" };

test("p7p4b review finding 2: the existing shared binding survives a build Worker restart", async () => {
  const made = {};
  assert.equal(await sharedBinding(made, true, async () => assert.fail("made a second binding")), made);
  await assert.rejects(sharedBinding(undefined, true, async () => made), /unavailable/);
  assert.equal(await sharedBinding(undefined, false, async () => made), made);
});

test("p7p4b review finding 2: startDemo retries an unavailable binding, then reports it", async () => {
  mock.timers.enable({ apis: ["setTimeout"] });
  try {
    let calls = 0;
    const h = host(fake(async () => { calls++; throw Error("unavailable"); }), "r");
    const started = h.startDemo(demo).then(() => "started", error => error.message);
    for (let i = 0; i < 25; i++) {
      await Promise.resolve();
      await Promise.resolve();
      mock.timers.tick(250);
    }
    assert.equal(await started, "unavailable");
    assert.equal(calls, 21);
    // It recovers when the binding comes back within the retries.
    let n = 0;
    const p = port();
    const again = host(fake(async () => { if (n++ < 3) throw Error("unavailable"); return p; }), "r");
    const ok = again.startDemo(demo);
    for (let i = 0; i < 10; i++) {
      await new Promise(resolve => setImmediate(resolve));
      mock.timers.tick(250);
    }
    await ok;
    assert.equal(p.starts, 1);
    assert.equal(get(again.demoView)?.id, "cart");
  } finally {
    mock.timers.reset();
  }
});

test("p7p4b review finding 5: stopDemo during startDemo's awaits leaves no pinned demo, lane or Worker", async () => {
  let release;
  const p = port();
  const h = host(fake(() => new Promise(resolve => { release = () => resolve(p); })), "r");
  const started = h.startDemo(demo);
  h.stopDemo();
  release();
  await started;
  assert.equal(p.starts, 0, "no Worker started");
  assert.equal(get(h.demoView), undefined, "no lane view");
  // A later start still works.
  const second = h.startDemo(demo);
  release();
  await second;
  assert.equal(p.starts, 1);
});

test("gate review: browser floor: refused approval frees the build slot (a new Build can start)", async () => {
  globalThis.window ??= { setTimeout, clearTimeout, setInterval, clearInterval };
  globalThis.window.setInterval ??= setInterval;
  globalThis.window.clearInterval ??= clearInterval;
  let begun = 0;
  let cancelled = 0;
  const session = () => ({
    disclosure: { build_ms: 1000 }, goals: ["G"], requestText: "r", requestBytes: 1, cached: false,
    approve: () => Promise.reject(Error("user_activation")),
    cancel() { cancelled++; },
  });
  const controller = { ...fake(async () => ({})), ready: async () => {}, grant: () => undefined,
    async beginBuild() { begun++; return session(); } };
  const h = host(controller, "r");
  h.edit({ id: "p/a.velme", source: "", lock: "", artifacts: [], goal: "G", input: "{}" }, false, false);
  const settle = async () => { for (let i = 0; i < 20; i++) await new Promise(resolve => setImmediate(resolve)); };
  h.startBuild("tuple");
  await settle();
  assert.equal(begun, 1);
  h.approveBuild();
  await settle();
  assert.equal(cancelled, 1, "the refused handle is cancelled through its normal path");
  assert.equal(get(h.state).active, undefined, "the build ended");
  h.startBuild("tuple");
  await settle();
  assert.equal(begun, 2, "a new Build starts");
});

test("verified gallery lessons and panel lists reject missing or invalid metadata", async () => {
  const { gallery } = await import("./project.ts");
  const hash = "a".repeat(64);
  const source = "examples/pricing.velme", lock = "examples/velme.lock";
  const card = { source, lock, goal: "Pricing", input: {}, lesson: "Updated lesson", panels: ["Run"],
    sha256: { [source]: hash, [lock]: hash } };
  function read(overrides) {
    const manifest = { gallery: [{ ...card, ...overrides }], sha256: { [`assets/gallery-${hash}.txt`]: hash } };
    return gallery(manifest, JSON.stringify(manifest))[0];
  }
  assert.equal(read({}).lesson, "Updated lesson");
  assert.deepEqual(read({}).panels, ["Run"]);
  for (const lesson of [undefined, " ", "two\nlines", 1]) assert.throws(() => read({ lesson }));
  for (const panels of [undefined, [], "Run", ["Run", "Run"], ["unknown"]]) assert.throws(() => read({ panels }));
});

test("ac_web_05 each live preview links its pinned source, tests and lock", async () => {
  const { readFileSync } = await import("node:fs");
  const { demoLinks } = await import("./host.ts");
  const { dir, demos } = JSON.parse(readFileSync("../tests/browser/state.json", "utf8"));
  assert.ok(demos.length);
  for (const demo of demos) {
    for (const [tag, ref] of [[undefined, "main"], ["v0.5.0-alpha.1", "v0.5.0-alpha.1"]]) {
      const base = "https://github.com/velme-lang/velme/blob/" + ref + "/" + dir + "/";
      assert.deepEqual(demoLinks(demo, tag), { source: base + demo.file, lock: base + "velme.lock" });
    }
    assert.match(readFileSync("../" + dir + "/" + demo.file, "utf8"), /^    examples:$/m);
    assert.ok(readFileSync("../" + dir + "/velme.lock", "utf8").includes('"' + demo.file + '"'));
  }
});
