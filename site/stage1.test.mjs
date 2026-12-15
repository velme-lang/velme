import assert from "node:assert/strict";
import test from "node:test";
import { StateHost } from "./stage1.ts";

// A stand-in Worker: the binding's fence, busy, stale and termination rules, without a browser.
const workers = [];
let nextHandshake;
class FakeWorker {
  constructor(url, options) {
    this.url = url;
    this.options = options;
    this.handshake = nextHandshake;
    this.sent = [];
    this.terminated = false;
    workers.push(this);
  }
  postMessage(data) {
    this.sent.push(data);
    if (data.op === "init" && this.handshake !== "silent") queueMicrotask(() => this.onmessage?.({ data: this.handshake ?? handshake }));
  }
  terminate() {
    this.terminated = true;
  }
}
globalThis.Worker = FakeWorker;
globalThis.window = { setTimeout, clearTimeout };

const pin = { id: "r", glueSource: "g", stateWorker: "w", stateWorkerSource: "ws", stateTable: "t" };
const handshake = { build: "r", protocol: "velme-web/1", role: "state", workerSource: "ws", glueSource: "g", stateTable: "t" };
const manifest = {
  release_id: "r", state_table: "state-table.json", workers: { state: "state-worker.mjs" },
  sha256: { "state-table.json": "t", "state-worker.mjs": "w", "releases/r/state-table-t.json": "t",
    "releases/r/state-worker-w.mjs": "w" },
};
const table = JSON.stringify({ format: "velme-state-table/1", release: "r",
  demos: [{ id: "cart", initial: '{"lines":[],"selected":""}', events: [{ kind: "add" }] }] });
const fence = { epoch: "1", revision: "2", generation: "3" };
const encoder = new TextEncoder();

function host(digest = "t") {
  return new StateHost(manifest, new ArrayBuffer(8), pin, async () => encoder.encode(table).buffer, async () => digest);
}

function frame(...fields) {
  const parts = fields.map(field => encoder.encode(field));
  const bytes = new Uint8Array(parts.reduce((sum, part) => sum + 4 + part.length, 0));
  let offset = 0;
  for (const part of parts) {
    new DataView(bytes.buffer).setUint32(offset, part.length, true);
    bytes.set(part, offset + 4);
    offset += 4 + part.length;
  }
  return bytes;
}

function header(worker, extra) {
  const sent = worker.sent.at(-1).frame;
  const view = new DataView(sent.buffer);
  const request = JSON.parse(new TextDecoder().decode(sent.subarray(4, 4 + view.getUint32(0, true))));
  const { demo, kind, ...ids } = request;
  return JSON.stringify({ ...ids, ...extra });
}

test("p7p4a binding refuses a substituted table before creating the state Worker", async () => {
  workers.length = 0;
  await assert.rejects(host("x").start(), /mixed state table/);
  assert.equal(workers.length, 0);
  const tampered = new StateHost({ ...manifest, workers: { state: "worker.mjs" } }, new ArrayBuffer(8), pin,
    async () => encoder.encode(table).buffer, async () => "t");
  await assert.rejects(tampered.start(), /mixed manifest/);
  assert.equal(workers.length, 0);
});

test("p7p4a binding checks the whole handshake and the fixed state role", async () => {
  for (const change of [{ role: "build" }, { stateTable: "x" }, { workerSource: "x" }, { build: "x" }, { protocol: "x" }]) {
    workers.length = 0;
    const state = host();
    nextHandshake = { ...handshake, ...change };
    await assert.rejects(state.start(), /mixed handshake/);
    nextHandshake = undefined;
    assert(workers[0].terminated);
    await assert.rejects(state.step("cart", "add", "{}", "{}", fence), /unavailable/);
  }
  workers.length = 0;
  const state = host();
  await state.start();
  assert.equal(workers[0].options.name, "state");
  assert.equal(workers[0].url, "/releases/r/state-worker-w.mjs");
  assert.deepEqual(Object.keys(workers[0].sent[0]), ["op", "bytes", "table"]);
});

test("p7p4a binding fences replies, refuses stale ones and keeps one step in flight", async () => {
  workers.length = 0;
  const state = host();
  await state.start();
  const worker = workers[0];
  const step = state.step("cart", "add", "{}", "{}", fence);
  await assert.rejects(state.step("cart", "add", "{}", "{}", fence), /busy/);
  worker.onmessage({ data: { op: "step", reply: frame(header(worker, { status: "ok" }), "{}", "[]") } });
  assert.deepEqual(await step, { status: "ok", nextState: "{}", intents: "[]" });

  const refused = state.step("cart", "add", "{}", "{}", fence);
  worker.onmessage({ data: { op: "step", reply: frame(header(worker, { status: "refused", code: "fuel" })) } });
  assert.deepEqual(await refused, { status: "refused", code: "fuel" });

  // A reply fenced to another event or generation is stale: discarded, and the step waits for its own reply.
  const waiting = state.step("cart", "add", "{}", "{}", fence);
  worker.onmessage({ data: { op: "step", reply: frame(header(worker, { status: "ok" }).replace('"event":"3"', '"event":"2"'), "{}", "[]") } });
  worker.onmessage({ data: { op: "step", reply: frame(header(worker, { status: "ok" }).replace('"generation":"3"', '"generation":"4"'), "{}", "[]") } });
  await assert.rejects(state.step("cart", "add", "{}", "{}", fence), /busy/);
  worker.onmessage({ data: { op: "step", reply: frame(header(worker, { status: "ok" }), "{}", "[1]") } });
  assert.deepEqual(await waiting, { status: "ok", nextState: "{}", intents: "[1]" });

  for (const forged of [
    () => frame(header(worker, { status: "refused", code: "anything" })),
    () => frame(header(worker, { status: "refused", code: "fuel" }), "{}", "[]"),
    () => frame(header(worker, { status: "ok" }), "{}"),
  ]) {
    const pending = state.step("cart", "add", "{}", "{}", fence);
    worker.onmessage({ data: { op: "step", reply: forged() } });
    await assert.rejects(pending, /stale|extra reply/);
  }
  await assert.rejects(state.step("cart", "add", "{}", "{}", { ...fence, epoch: "01" }), /malformed_protocol/);
});

test("p7p4a binding termination discards the step in flight and restarts with a new instance", async () => {
  workers.length = 0;
  const state = host();
  await state.start();
  const inflight = state.step("cart", "add", "{}", "{}", fence);
  const first = workers[0];
  state.terminate();
  await assert.rejects(inflight, /terminated/);
  assert(first.terminated);
  first.onmessage?.({ data: { op: "step", reply: frame(header(first, { status: "ok" }), "{}", "[]") } });
  await state.start();
  const second = workers[1];
  const step = state.step("cart", "add", "{}", "{}", fence);
  assert.match(header(second, {}), /"instance":"2"/);
  second.onmessage({ data: { op: "step", reply: frame(header(second, { status: "ok" }), "{}", "[]") } });
  assert.equal((await step).status, "ok");
});

const settle = () => new Promise(resolve => setImmediate(resolve));

test("p7p4a review finding 2: terminate() or a second start() supersedes a start in progress", async () => {
  workers.length = 0;
  const state = host();
  const early = state.start();
  state.terminate();
  await assert.rejects(early, /terminated/);
  assert.equal(workers.length, 0, "no Worker is created once its start is superseded");

  nextHandshake = "silent";
  const handshaking = state.start();
  while (workers.length === 0) await settle();
  state.terminate();
  await assert.rejects(handshaking, /terminated/);
  assert(workers[0].terminated, "the Worker in its handshake is terminated");
  assert.equal(state.running, false);
  nextHandshake = undefined;

  workers.length = 0;
  const first = state.start();
  const second = state.start();
  await assert.rejects(first, /terminated/);
  await second;
  assert.equal(workers.filter(worker => !worker.terminated).length, 1, "one live state Worker");
  assert(state.running);
});

test("p7p4a review finding 3: a terminated instance's queued reply leaves the new instance's step alone", async () => {
  workers.length = 0;
  const state = host();
  await state.start();
  const old = workers[0];
  const queued = old.onmessage;
  state.step("cart", "add", "{}", "{}", fence).catch(() => {});
  const late = frame(header(old, { status: "ok" }), "{}", "[]");
  state.terminate();
  assert.equal(old.onmessage, null, "terminate detaches the old Worker");
  await state.start();
  const current = workers[1];
  const step = state.step("cart", "add", "{}", "{}", fence);
  queued({ data: { op: "step", reply: late } });
  current.onmessage({ data: { op: "step", reply: late } });
  await assert.rejects(state.step("cart", "add", "{}", "{}", fence), /busy/, "the step is still in flight");
  current.onmessage({ data: { op: "step", reply: frame(header(current, { status: "ok" }), "{}", "[]") } });
  assert.equal((await step).status, "ok");
});

test("p7p4a arch C1: an unfenced Worker error rejects the step in flight with one code and ends the instance", async () => {
  for (const [error, code] of [["unreachable", "malformed_protocol"], ["linear memory limit", "malformed_protocol"],
    ["fuel", "fuel"], ["malformed_protocol", "malformed_protocol"]]) {
    workers.length = 0;
    const state = host();
    await state.start();
    const step = state.step("cart", "add", "{}", "{}", fence);
    workers[0].onmessage({ data: { op: "step", error } });
    await assert.rejects(step, error => error.message === code);
    assert(workers[0].terminated, "the faulted Worker is terminated");
    assert.equal(state.running, false);
  }
});

// The real Worker entry, run in Node over a stand-in glue: its step error channel and the poisoned state after a fault.
test("p7p4a arch C1: the state Worker posts only safe codes and refuses every step after a fault", async () => {
  const { mkdtemp, readFile, writeFile, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const { pathToFileURL } = await import("node:url");
  const hex = async bytes => Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256", bytes)),
    b => b.toString(16).padStart(2, "0")).join("");
  const wasm = new Uint8Array([1, 2, 3]).buffer;
  const tableBytes = new Uint8Array([4, 5]).buffer;
  const release = await hex(wasm);
  const dir = await mkdtemp(join(tmpdir(), "velme-state-worker-"));
  try {
    const entry = (await readFile(new URL("../crates/velme-web/state-worker.mjs", import.meta.url), "utf8"))
      .replace("__VELME_RELEASE__", release).replace("__VELME_STATE_TABLE__", await hex(tableBytes));
    await writeFile(join(dir, "state-worker.mjs"), entry);
    await writeFile(join(dir, "velme_web.js"), `
      export const memory = { buffer: { byteLength: 1024 } };
      export default async () => ({ memory });
      export const protocol = () => "velme-web/1";
      export const glueBuild = ${JSON.stringify(release)};
      export const glueSource = "g";
      export class StateWorker {
        step(frame) {
          const mode = frame[0];
          if (mode === 1) throw "malformed_protocol";
          if (mode === 2) throw new WebAssembly.RuntimeError("unreachable");
          if (mode === 3) { memory.buffer.byteLength = 200 * 1024 * 1024; return new Uint8Array([9]); }
          return new Uint8Array([7]);
        }
      }`);
    const posted = [];
    globalThis.self = { postMessage: data => posted.push(data) };
    await import(pathToFileURL(join(dir, "state-worker.mjs")).href);
    const send = async data => {
      posted.length = 0;
      await self.onmessage({ data });
      return posted[0];
    };
    const frame = mode => ({ op: "step", frame: new Uint8Array([mode]) });
    assert.equal((await send({ op: "init", bytes: wasm, table: tableBytes })).role, "state");
    assert.deepEqual([...(await send(frame(0))).reply], [7]);
    // A code from the adapter leaves the instance usable.
    assert.deepEqual(await send(frame(1)), { op: "step", error: "malformed_protocol" });
    assert.deepEqual([...(await send(frame(0))).reply], [7]);
    // A trap posts a code, never its text, and poisons the instance.
    assert.deepEqual(await send(frame(2)), { op: "step", error: "malformed_protocol" });
    assert.deepEqual(await send(frame(0)), { op: "step", error: "malformed_protocol" }, "refused after a trap");
    // So does the memory limit, as fuel.
    const { memory } = await import(pathToFileURL(join(dir, "velme_web.js")).href);
    memory.buffer.byteLength = 1024;
    await import(pathToFileURL(join(dir, "state-worker.mjs")).href + "?fresh");
    assert.equal((await send({ op: "init", bytes: wasm, table: tableBytes })).role, "state");
    assert.deepEqual(await send(frame(3)), { op: "step", error: "fuel" });
    memory.buffer.byteLength = 1024;
    assert.deepEqual(await send(frame(0)), { op: "step", error: "malformed_protocol" }, "refused after the limit");
  } finally {
    delete globalThis.self;
    await rm(dir, { recursive: true, force: true });
  }
});

// P7p4b: the live preview lane over a stand-in port (queue, watchdog, disable rule, selectors, restart, intents).
const { DemoLane, applyIntents } = await import("./stage1.ts");
const cartSpec = {
  id: "cart", file: "cart.velme", initial: '{"lines":[],"selected":""}', kinds: ["add", "remove", "select"],
  catalog: ['{"name":"Mug","price":12,"sku":"mug"}', '{"name":"Tea","price":4.5,"sku":"tea"}'],
  targets: ["cart.add:mug", "cart.total"], source: "", lock: "", artifacts: [], goal: "CartAdd", input: "{}",
};
const line = (sku, quantity = 1, price = 12) => ({ sku, name: sku, price, quantity });

// A port whose replies the test releases by hand; `terminate` rejects the step in flight like the real binding.
function port() {
  const sent = [];
  const self = {
    running: true, starts: 0, terminations: 0, sent,
    async start() { self.starts += 1; self.running = true; },
    terminate() {
      self.terminations += 1;
      self.running = false;
      self.pending?.reject(Error("terminated"));
      self.pending = undefined;
    },
    step(demo, kind, state, payload, fence) {
      sent.push({ demo, kind, state, payload, fence });
      return new Promise((resolve, reject) => { self.pending = { resolve, reject }; });
    },
    answer(reply) { const p = self.pending; self.pending = undefined; p.resolve(reply); },
  };
  return self;
}
const ok = (state, intents = []) => ({ status: "ok", nextState: JSON.stringify(state), intents: JSON.stringify(intents) });
const tick = (ms = 0) => new Promise(resolve => setTimeout(resolve, ms));

function lane(watchdog = 100) {
  const p = port();
  const events = [];
  const l = new DemoLane(p, { stage0: (kind, fields) => { events.push({ kind, ...fields }); return true; }, changed: () => {} }, watchdog);
  l.activate(cartSpec, "1");
  return { p, l, events };
}

test("p7p4b lane sends canonical payloads, one step at a time, and commits next state with intents together", async () => {
  const { p, l, events } = lane();
  l.send("add", ["mug"], true);
  l.send("remove", ["mug"], true);
  await tick();
  assert.equal(p.sent.length, 1);
  assert.equal(p.sent[0].payload, '{"name":"Mug","price":12,"sku":"mug"}');
  assert.deepEqual(p.sent[0].fence, { epoch: "1", revision: "0", generation: "0" });
  assert.equal(l.view().queued, 1);
  p.answer(ok({ lines: [line("mug")], selected: "" }, [{ kind: "scroll", target: "cart.total" }]));
  await tick();
  assert.equal(p.sent[1].payload, '{"sku":"mug"}');
  assert.equal(p.sent[1].state, ok({ lines: [line("mug")], selected: "" }).nextState);
  assert.deepEqual(p.sent[1].fence, { epoch: "1", revision: "0", generation: "1" });
  const view = l.view();
  assert.deepEqual(view.intents, [{ kind: "scroll", target: "cart.total" }]);
  assert.equal(view.lines[0].price, "12.00");
  assert.deepEqual(events.map(e => e.kind), ["demo_activate", "demo_step", "demo_commit", "demo_step"]);
  assert(events.every(e => e.epoch === "1"));
  // A form payload is Velme canonical text (R-IR-21 escapes): sorted keys, `\"` and `\n`, other text literal. Text that
  // is not well formed is refused before anything is sent.
  const formPort = port();
  const form = new DemoLane(formPort, { stage0: () => true, changed: () => {} });
  form.activate({ ...cartSpec, id: "form", kinds: ["commit"] }, "1");
  form.send("commit", ["name", 'a"\u2028\u007f\n\u0001\\é'], true);
  await tick();
  assert.equal(formPort.sent[0].payload, '{"name":"name","value":"a\\"\u2028\u007f\\n\\u0001\\\\é"}');
  formPort.answer(ok({ fields: [], errors: [] }));
  await tick();
  form.send("commit", ["name", "\ud800"], true);
  await tick();
  assert.equal(formPort.sent.length, 1);
  assert.match(form.view().status, /cannot be sent/);
});

test("p7p4b lane refuses a ninth waiting event with a visible status and keeps the queue", async () => {
  const { p, l } = lane();
  for (let i = 0; i < 10; i++) l.send("add", ["mug"], true);
  await tick();
  assert.equal(l.view().queued, 8);
  assert.match(l.view().status, /Too many actions/);
  assert.equal(p.sent.length, 1);
});

test("p7p4b watchdog terminates the Worker, drops the queue, keeps the state, applies no intents and restarts lazily", async () => {
  const { p, l, events } = lane(20);
  l.send("add", ["mug"], true);
  await tick();
  p.answer(ok({ lines: [line("mug")], selected: "" }));
  await tick();
  l.send("add", ["tea"], true);
  l.send("add", ["tea"], true);
  await tick(60);
  assert.equal(p.terminations, 1);
  const view = l.view();
  assert.equal(view.queued, 0);
  assert.equal(view.lines.length, 1);
  assert.deepEqual(view.intents, []);
  assert.match(view.status, /too long/);
  assert.equal(events.at(-1).kind, "demo_failed");
  assert.equal(events.at(-1).code, "timeout");
  // The next event restarts the Worker (the handshake is not watched) and runs from the committed state.
  const starts = p.starts;
  l.send("add", ["tea"], true);
  await tick();
  assert.equal(p.starts, starts + 1);
  assert.equal(p.sent.at(-1).state, ok({ lines: [line("mug")], selected: "" }).nextState);
  assert.equal(p.sent.at(-1).fence.generation, "1");
  p.answer(ok({ lines: [line("mug"), line("tea")], selected: "" }));
  await tick();
  assert.equal(l.view().lines.length, 2);
});

test("p7p4b three consecutive failures disable the demo for the page load; a commit resets the count", async () => {
  const { p, l, events } = lane(5);
  for (let i = 0; i < 2; i++) { l.send("add", ["mug"], true); await tick(30); }
  l.send("add", ["mug"], true);
  await tick();
  p.answer(ok({ lines: [line("mug")], selected: "" }));
  await tick();
  // The commit broke the run: two more timeouts do not disable.
  for (let i = 0; i < 2; i++) { l.send("add", ["mug"], true); await tick(30); }
  assert.equal(l.view().disabled, false);
  l.send("add", ["mug"], true);
  await tick(30);
  assert.equal(l.view().disabled, true);
  assert.equal(events.at(-1).code, "disabled");
  const sent = p.sent.length;
  l.send("add", ["mug"], true);
  await tick(10);
  assert.equal(p.sent.length, sent);
  // Activation again in the same page load keeps it disabled.
  l.activate(cartSpec, "2");
  assert.equal(l.view().disabled, true);
  assert.match(l.view().status, /three failed steps/);
});

test("p7p4b refused replies commit nothing, apply no intents and count toward the disable rule", async () => {
  const { p, l } = lane();
  l.send("add", ["mug"], true);
  await tick();
  p.answer({ status: "refused", code: "fuel" });
  await tick();
  assert.equal(l.view().lines.length, 0);
  assert.deepEqual(l.view().intents, []);
  assert.match(l.view().status, /refused/);
});

test("p7p4b selectors are host-minted, valid for one commit and refused when stale", async () => {
  const { p, l } = lane();
  l.send("add", ["mug"], true);
  await tick();
  p.answer(ok({ lines: [line("mug")], selected: "" }));
  await tick();
  l.send("select", ["mug"], true);
  await tick();
  assert.equal(p.sent.at(-1).payload, '{"selected":"s1"}');
  p.answer(ok({ lines: [line("mug")], selected: "s1" }));
  await tick();
  let view = l.view();
  assert.equal(view.lines[0].selected, true);
  assert.equal(view.lines[0].selector, "s1");
  // The next commit moves the rows: the selection renders as none even though the state still says s1.
  l.send("add", ["mug"], true);
  await tick();
  p.answer(ok({ lines: [line("mug", 2)], selected: "s1" }));
  await tick();
  assert.equal(l.view().lines[0].selected, false);
  // A select queued behind another step is stale when its turn comes: refused, nothing sent.
  l.send("add", ["mug"], true);
  l.send("select", ["mug"], true);
  await tick();
  const sent = p.sent.length;
  p.answer(ok({ lines: [line("mug", 3)], selected: "s1" }));
  await tick();
  assert.equal(p.sent.length, sent);
  assert.match(l.view().status, /out of date/);
});

test("p7p4b a reply that arrives after a restart is discarded and a new epoch starts from the initial state", async () => {
  const { p, l, events } = lane();
  l.send("add", ["mug"], true);
  await tick();
  l.restart();
  p.answer(ok({ lines: [line("mug")], selected: "" }, [{ kind: "focus", target: "cart.total" }]));
  await tick();
  assert.equal(l.view().lines.length, 0);
  assert.deepEqual(l.view().intents, []);
  assert(!events.some(e => e.kind === "demo_commit"));
  l.send("add", ["tea"], true);
  await tick();
  assert.deepEqual(p.sent.at(-1).fence, { epoch: "1", revision: "1", generation: "0" });
  p.answer(ok({ lines: [line("tea")], selected: "" }));
  await tick();
  l.activate(cartSpec, "2");
  assert.equal(l.view().lines.length, 0);
  assert.equal(l.view().id, "cart");
});

test("p7p4b a commit Stage 0 does not apply is discarded", async () => {
  const p = port();
  const l = new DemoLane(p, { stage0: kind => kind !== "demo_commit", changed: () => {} });
  l.activate(cartSpec, "1");
  l.send("add", ["mug"], true);
  await tick();
  p.answer(ok({ lines: [line("mug")], selected: "" }, [{ kind: "focus", target: "cart.total" }]));
  await tick();
  assert.equal(l.view().lines.length, 0);
  assert.deepEqual(l.view().intents, []);
});

test("p7p4b intents go through the closed target map and never steal focus", () => {
  const focused = [];
  const scrolled = [];
  const element = target => ({ dataset: { target }, focus() { focused.push(target); }, scrollIntoView() { scrolled.push(target); } });
  const total = element("cart.total");
  const add = element("cart.add:mug");
  const pane = { querySelectorAll: () => ({ forEach: f => [total, add].forEach(f) }), contains: node => node === inside };
  const inside = {};
  globalThis.document = { activeElement: inside, body: {} };
  const targets = ["cart.add:mug", "cart.total"];
  const intents = [
    { kind: "focus", target: "cart.total" }, { kind: "scroll", target: "cart.total" },
    { kind: "focus", target: "cart.add:mug" }, { kind: "focus", target: "x\"] , body" },
    { kind: "focus", target: "cart.add:not-there" },
  ];
  applyIntents(pane, targets, intents, true);
  assert.deepEqual(focused, ["cart.add:mug"]);
  assert.deepEqual(scrolled, ["cart.total"]);
  // Focus is never taken when the editor (outside the pane) holds it, or when the event was not a pane gesture.
  focused.length = 0;
  globalThis.document.activeElement = {};
  applyIntents(pane, targets, intents, true);
  globalThis.document.activeElement = inside;
  applyIntents(pane, targets, intents, false);
  assert.deepEqual(focused, []);
  // A control replaced by the commit leaves focus on the body: the intent may move it, in the pane's own gesture.
  globalThis.document.activeElement = globalThis.document.body;
  applyIntents(pane, targets, intents, true);
  assert.deepEqual(focused, ["cart.add:mug"]);
});

test("p7p4b the binding loads the demos from the verified table without starting a Worker", async () => {
  workers.length = 0;
  const state = host();
  const demos = await state.load();
  assert.equal(workers.length, 0);
  assert.equal(demos[0].id, "cart");
  await assert.rejects(host("x").load(), /mixed state table/);
});

test("p7p4b review finding 7: a select queued behind any step is refused, even when that step was refused", async () => {
  const { p, l } = lane();
  l.send("add", ["mug"], true);
  l.send("select", ["mug"], true);
  await tick();
  p.answer({ status: "refused", code: "fuel" });
  await tick();
  assert.equal(p.sent.length, 1, "the select was never sent");
  assert.match(l.view().status, /out of date/);
});

test("p7p4b review finding 6: refused events do not mint selectors or evict a committed one", async () => {
  const { p, l } = lane();
  l.send("add", ["mug"], true);
  await tick();
  p.answer(ok({ lines: [line("mug")], selected: "" }));
  await tick();
  l.send("select", ["mug"], true);
  await tick();
  p.answer(ok({ lines: [line("mug")], selected: "s1" }));
  await tick();
  assert.equal(l.view().lines[0].selected, true);
  l.send("add", ["mug"], true);
  for (let i = 0; i < 8; i++) l.send("add", ["mug"], true);
  for (let i = 0; i < 100; i++) l.send("select", ["mug"], true);
  assert.equal(l.view().queued, 8);
  assert.equal(l.view().lines[0].selected, true, "the committed selector survives refused clicks");
});
