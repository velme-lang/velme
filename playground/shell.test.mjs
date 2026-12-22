import assert from "node:assert/strict";
import test from "node:test";
import { frame, sections } from "./stage1.ts";
import { harness, theme, font, size, turn, record, settings, pin } from "./tests/shell-harness.mjs";

test("ac_web_06 holds startup, validates fields and commits the FIFO against the preceding bytes", async t => {
  const { lane, latest, commits, notices } = harness(t);
  for (const change of [{ ...theme, font: "Menlo" }, { ...theme, value: "red" }, { ...font, value: "menlo" },
    { ...size, value: 18 }, { ...size, value: "016" }, { kind: "SetTheme", value: "dark" },
    { kind: ["set_theme"], value: "dark" }]) {
    assert.equal(await lane.submit(change).result, "refused");
  }
  const events = [theme, font, size, theme, font, size, theme, theme];
  const pending = events.map(e => lane.submit(e));
  assert.equal(await lane.submit(size).result, "overflow");
  assert.match(notices.at(-1), /busy/);
  await turn();
  assert.equal(latest().last.op, "init");
  latest().ready();
  pending.push(lane.submit(size));
  assert.equal(await lane.submit(font).result, "overflow");
  for (const field of ["release", "instance", "epoch", "record", "generation", "event"]) latest().reply({ [field]: "wrong" });
  assert.equal(commits.length, 0);
  for (const request of pending) {
    const duplicate = latest().reply();
    duplicate();
    assert.equal(await request.result, "committed");
  }
  assert.equal(commits.length, 9);
  assert.equal(lane.status.generation, "9");
  assert.deepEqual(JSON.parse(commits[2]), { theme: "dark", font: "Menlo", size: "24" });
  assert.equal(lane.status.failures, 0);
});

test("ac_web_06 waiting and active cancellation, reset and disposal retire timers and attempts", async t => {
  const { lane, timers, latest } = harness(t);
  const waiting = lane.submit(theme);
  const active = lane.submit(font);
  waiting.cancel();
  waiting.cancel();
  assert.equal(await waiting.result, "cancelled");
  await turn();
  const first = latest();
  first.ready();
  const skip = lane.submit(theme);
  const keep = lane.submit(size);
  skip.cancel();
  active.cancel();
  assert.equal(first.dead, true);
  assert.equal(await active.result, "cancelled");
  assert.equal(await skip.result, "cancelled");
  await turn();
  latest().ready();
  first.reply();
  timers[0].fn();
  timers[1].fn();
  await turn();
  latest().reply();
  assert.equal(await keep.result, "committed");
  const old = [lane.submit(theme), lane.submit(font)];
  lane.reset();
  latest().reply();
  assert.deepEqual(await Promise.all(old.map(p => p.result)), ["superseded", "superseded"]);
  assert.equal(lane.status.epoch, "1");
  assert.deepEqual(JSON.parse(lane.status.bytes), { font: "monospace", theme: "system", size: "24" });
  const next = lane.submit(theme);
  await turn();
  lane.dispose();
  latest().ready();
  assert.equal(await next.result, "superseded");
  assert.equal(await lane.submit(font).result, "superseded");
  assert.equal(lane.status.failures, 0);
});

test("ac_web_06 deadline and handshake failures count once even without events", async t => {
  const { lane, timers, latest, instances, notices } = harness(t);
  await turn();
  assert.equal(timers[0].ms, 30000);
  timers[0].fn();
  latest().ready();
  assert.equal(lane.status.failures, 1);
  lane.reset();
  for (const wrong of [{ role: "state" }, { instance: "1" }]) {
    const requests = Array.from({ length: 8 }, () => lane.submit(size).result);
    await turn();
    latest().ready(wrong);
    assert.deepEqual(await Promise.all(requests), Array(8).fill("superseded"));
    assert.equal(latest().dead, true);
  }
  assert.equal(lane.status.failures, 3);
  assert.equal(await lane.submit(theme).result, "disabled");
  assert.equal(instances.length, 3);
  assert.doesNotMatch(notices.at(-1), /built-in/);
});

test("ac_web_06 timeout, fault, restart, successful commit and refused publication", async t => {
  const { lane, timers, latest, notices } = harness(t);
  await turn();
  latest().ready();
  const first = lane.submit(theme);
  const rest = lane.submit(font);
  assert.equal(timers.at(-1).ms, 100);
  timers.at(-1).fn();
  assert.equal(latest().dead, undefined);
  assert.equal(await first.result, "failed");
  assert.equal(await rest.result, "superseded");
  assert.equal(lane.status.code, "timeout");
  assert.equal(notices.at(-1), "Settings weren’t changed. Your previous settings are still active.");
  const fault = lane.submit(theme);
  await turn();
  latest().ready();
  latest().onerror();
  assert.equal(await fault.result, "failed");
  assert.equal(lane.status.failures, 2);
  const ok = lane.submit(size);
  await turn();
  latest().ready();
  latest().reply();
  assert.equal(await ok.result, "committed");
  assert.equal(lane.status.failures, 0);
  for (const args of [[{}, "[]", {}, "refused"], [{}, "[{}]"], [{}, "[]", { font: "Menlo" }]]) {
    const request = lane.submit(theme);
    latest().reply(...args);
    assert.equal(await request.result, "refused");
  }
  assert.equal(lane.status.disabled, true);
  assert.equal(lane.status.generation, "1");
});

test("ac_web_06 a third refused host commit flushes all waiting work", async t => {
  const { lane, latest } = harness(t, false);
  await turn();
  latest().ready();
  const events = Array.from({ length: 5 }, () => lane.submit(size).result);
  for (let i = 0; i < 3; i++) latest().reply();
  assert.deepEqual(await Promise.all(events), ["refused", "refused", "refused", "superseded", "superseded"]);
  assert.equal(lane.status.generation, "0");
});

test("ac_web_06 even a matching digest cannot authorize a swapped binding", async t => {
  const { lane, instances } = harness(t, true, { ...record, events: [...record.events].reverse() });
  await turn();
  assert.equal(lane.status.code, "startup");
  assert.equal(instances.length, 0);
});

test("ac_web_06 retiring startup aborts both pending asset requests", async t => {
  let pending = 0;
  const { lane, timers } = harness(t, true, record, (_path, _cap, signal) => new Promise((_, reject) => {
    pending++;
    signal?.addEventListener("abort", () => { pending--; reject(signal.reason); }, { once: true });
  }));
  for (let i = 0; i < 10; i++) {
    assert.equal(pending, 2);
    lane.reset();
    assert.equal(pending, 0);
    lane.submit(theme);
  }
  timers.at(-1).fn();
  assert.equal(pending, 0);
  lane.submit(theme);
  assert.equal(pending, 2);
  lane.dispose();
  await turn();
  assert.equal(pending, 0);
  assert.equal(lane.status.failures, 1);
});

test("ac_web_06 reset and cancellation clear only the overflow notice", async t => {
  const { lane, timers, notices } = harness(t);
  const fill = async () => {
    const queue = Array.from({ length: 8 }, () => lane.submit(theme));
    assert.equal(await lane.submit(font).result, "overflow");
    assert.match(notices.at(-1), /busy/);
    return queue;
  };
  const queue = await fill();
  lane.reset();
  assert.equal(notices.at(-1), "");
  assert.deepEqual(await Promise.all(queue.map(e => e.result)), Array(8).fill("superseded"));
  const waiting = await fill();
  waiting[0].cancel();
  assert.equal(notices.at(-1), "");
  timers.at(-1).fn();
  const failure = notices.at(-1);
  assert.match(failure, /previous settings/);
  const restart = await fill();
  restart[0].cancel();
  assert.equal(notices.at(-1), failure);
  timers.at(-1).fn();
  lane.submit(theme);
  timers.at(-1).fn();
  lane.reset();
  assert.doesNotMatch(notices.at(-1), /built-in/);
});
