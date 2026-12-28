import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import test from "node:test";
import { createAdapter } from "@velme/svelte";

function setup(report = assert.fail, disconnect = () => {}) {
  const calls = [];
  const pending = new Set();
  let publish;
  const port = {
    initial: { step: 0 },
    disposed: "closed",
    onCommit(receive) {
      publish = receive;
      return () => { calls.push("disconnect"); disconnect(); };
    },
    submit(event) {
      calls.push(event);
      const { promise, resolve } = Promise.withResolvers();
      pending.add(resolve);
      return {
        result: promise,
        cancel() { if (pending.delete(resolve)) resolve("cancelled"); },
        host: port,
      };
    },
    dispose() {
      calls.push("dispose");
      for (const resolve of pending) resolve("stopped");
      pending.clear();
    },
  };
  const adapter = createAdapter(port, report);
  return { adapter, publish, calls, port };
}

test("ac_emb_17 current and equal commits stay ordered under reentry", () => {
  const { adapter, publish } = setup();
  const seen = [];
  const next = { step: 2, data: Object.freeze(["answer"]) };
  adapter.subscribe(value => {
    seen.push(["a", value.step, Object.isFrozen(value)]);
    if (value.step === 1) publish(next);
  });
  adapter.subscribe(value => seen.push(["b", value.step, Object.isFrozen(value)]));
  publish({ step: 1 });
  publish(next);
  adapter.subscribe(value => seen.push(["c", value.step, Object.isFrozen(value.data)]));
  assert.deepEqual(seen, [
    ["a", 0, true], ["b", 0, true], ["a", 1, true], ["b", 1, true],
    ["a", 2, true], ["b", 2, true], ["a", 2, true], ["b", 2, true], ["c", 2, true],
  ]);
});

test("ac_emb_17 subscriber errors and independent unsubscription during delivery", () => {
  const errors = [], seen = [];
  const { adapter, publish } = setup(error => { errors.push(error); throw Error("reporter failed"); });
  adapter.subscribe(value => { throw value.step; });
  function record(value) {
    seen.push(value.step);
    if (value.step) stop();
  }
  const stop = adapter.subscribe(record);
  adapter.subscribe(record);
  publish({ step: 1 });
  publish({ step: 2 });
  assert.deepEqual(errors, [0, 1, 2]);
  assert.deepEqual(seen, [0, 0, 1, 1, 2]);
});

test("ac_emb_17 only readable and cancellable typed submissions escape", async () => {
  const { adapter, calls } = setup();
  assert.deepEqual(Object.keys(adapter).sort(), ["dispose", "submit", "subscribe"]);
  const event = { kind: "next", answer: "yes" };
  const request = adapter.submit(event);
  assert.deepEqual(Object.keys(request).sort(), ["cancel", "result"]);
  assert.deepEqual(calls, [event]);
  request.cancel();
  assert.equal(await request.result, "cancelled");
});

test("ac_emb_17 dispose once settles work and fences late commits and requests", async () => {
  const { adapter, publish, calls } = setup();
  const seen = [];
  adapter.subscribe(({ step }) => {
    seen.push(step);
    if (step === 1) {
      publish({ step: 2 });
      adapter.dispose();
    }
  });
  const event = { kind: "next" };
  const first = adapter.submit(event);
  const second = adapter.submit(event);
  publish({ step: 1 });
  adapter.dispose();
  publish({ step: 3 });
  adapter.subscribe(value => seen.push(value.step))();
  const late = adapter.submit(event);
  late.cancel();
  assert.deepEqual(await Promise.all([first.result, second.result, late.result]), ["stopped", "stopped", "closed"]);
  assert.deepEqual(calls, [event, event, "disconnect", "dispose"]);
  assert.deepEqual(seen, [0, 1]);
});

test("ac_emb_17 a throwing disconnect still disposes the port", async () => {
  const { adapter, calls } = setup(undefined, () => { throw Error("disconnect failed"); });
  const event = { kind: "next" };
  const request = adapter.submit(event);
  assert.throws(() => adapter.dispose(), /disconnect failed/);
  adapter.dispose();
  assert.deepEqual(calls, [event, "disconnect", "dispose"]);
  assert.equal(await request.result, "stopped");
});

test("ac_emb_17 refuse synchronous commits and finish initial delivery before a later commit", async () => {
  const { adapter, publish, port } = setup();
  const seen = [];
  let refused, result;
  port.submit = () => {
    try { publish({ step: 1 }); } catch (error) { refused = error; }
    return { result: Promise.resolve().then(() => publish({ step: 2 })), cancel() {} };
  };
  adapter.subscribe(({ step }) => {
    if (step === 0) result = adapter.submit({ kind: "next" }).result;
    seen.push(step);
  });
  assert.deepEqual(seen, [0]);
  assert.match(refused.message, /synchronous commit/);
  await result;
  assert.deepEqual(seen, [0, 2]);
});

test("ac_emb_17 submission throws become rejected results and leave publication open", async () => {
  const { adapter, publish, port } = setup();
  const seen = [];
  adapter.subscribe(value => seen.push(value.step));
  port.submit = () => { throw Error("refused"); };
  const request = adapter.submit({ kind: "next" });
  request.cancel();
  await assert.rejects(request.result, /refused/);
  publish({ step: 1 });
  assert.deepEqual(seen, [0, 1]);
});

test("ac_emb_17 the request promise and cancel return cannot expose the port", async () => {
  const { adapter, port } = setup();
  class HostPromise extends Promise { port = port; }
  const result = HostPromise.resolve("done");
  port.submit = () => ({ result, cancel: () => port });
  const request = adapter.submit({ kind: "next" });
  assert.notEqual(request.result, result);
  assert.equal(request.result.port, undefined);
  assert.equal(request.cancel(), undefined);
  assert.equal(await request.result, "done");
});

test("ac_emb_17 cancel reaches only a live request once", async () => {
  const { adapter, port, calls } = setup();
  const cancelled = [];
  const work = [];
  port.submit = event => {
    const pending = Promise.withResolvers();
    work.push(pending);
    return { result: pending.promise, cancel: () => cancelled.push(event.kind) };
  };
  const [first, done, failed, last] = ["first", "done", "failed", "last"].map(kind => adapter.submit({ kind }));
  first.cancel();
  first.cancel();
  work[1].resolve("ok");
  await done.result;
  done.cancel();
  work[2].reject(Error("failed"));
  await assert.rejects(failed.result, /failed/);
  failed.cancel();
  port.dispose = () => { for (const request of work) request.resolve("stopped"); };
  adapter.dispose();
  last.cancel();
  await Promise.all([first.result, last.result]);
  assert.deepEqual(cancelled, ["first"]);
  assert.deepEqual(calls, ["disconnect"]);
});

test("ac_emb_17 remove and add listeners during delivery", () => {
  const { adapter, publish } = setup();
  const seen = [];
  adapter.subscribe(({ step }) => {
    if (step === 1) {
      remove();
      adapter.subscribe(value => seen.push("new" + value.step));
    }
  });
  const remove = adapter.subscribe(value => seen.push("old" + value.step));
  publish({ step: 1 });
  publish({ step: 2 });
  assert.deepEqual(seen, ["old0", "new1", "new2"]);
});

function typecheck(file) {
  const result = spawnSync(process.execPath, ["../../playground/node_modules/typescript/bin/tsc",
    "--noEmit", "--strict", "--module", "esnext", "--moduleResolution", "bundler", "--target", "es2022",
    "--skipLibCheck", "tests/" + file], { cwd: new URL(".", import.meta.url), encoding: "utf8", timeout: 30000 });
  assert.equal(result.status, 0, result.stdout + result.stderr);
}

test("ac_emb_17 ports and adapters cannot accept fewer kinds", () => typecheck("variance.ts"));
test("ac_emb_17 typed submit checks event kinds and payloads", () => typecheck("submission.ts"));
