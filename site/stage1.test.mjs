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
