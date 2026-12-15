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
