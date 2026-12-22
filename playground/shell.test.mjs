import assert from "node:assert/strict";
import test from "node:test";
import { ShellLane } from "./shell.ts";
import { frame, sections } from "./stage1.ts";
import { harness, theme, font, size, turn, record } from "./tests/shell-harness.mjs";

function startup(t) {
  const commits = [], publications = [], log = [];
  const worker = harness(t, true, record, undefined, release => new ShellLane(release,
    bytes => { commits.push(bytes); return true; }, () => {}, bytes => publications.push(bytes), e => log.push(e)));
  return { ...worker, commits, publications, log };
}

test("ac_web_06 warm-up precedes submissions on every start without consuming a sequence", async t => {
  const { lane, latest, timers, commits, publications, log } = startup(t);
  for (const [i, change] of [theme, font].entries()) {
    const before = lane.status;
    const pending = lane.submit(change);
    let settled = false;
    pending.result.then(() => settled = true);
    await turn();
    const worker = latest();
    worker.handshake();
    const [header, state, input] = sections(worker.last.frame);
    assert.equal(JSON.parse(header).event, "0", "expected warm-up before submission");
    assert.equal(state, record.initial);
    assert.deepEqual(JSON.parse(input), { value: "system" });
    assert.equal(lane.status.ready, false);
    assert.deepEqual(timers.map(t => t.ms), i ? [30000, 100, 30000] : [30000]);
    worker.warm();
    await turn();
    assert.deepEqual(lane.status, { ...before, ready: true });
    assert.deepEqual([commits.length, publications.length, log.length, settled], [i, i, 0, false]);
    const [next, prior] = sections(worker.last.frame);
    assert.equal(JSON.parse(next).event, String(i + 1));
    assert.equal(prior, before.bytes);
    assert.equal(timers.at(-1).ms, 100);
    worker.reply();
    assert.equal(await pending.result, "committed");
    lane.reset();
  }
});

test("ac_web_06 warm-up survives synchronization with an empty queue", async t => {
  const { lane, latest } = startup(t);
  await turn();
  const worker = latest();
  worker.handshake();
  const bytes = JSON.stringify({ ...JSON.parse(record.initial), theme: "dark" });
  lane.synchronize(bytes);
  assert.equal(lane.status.ready, false, "still warming up");
  assert.equal(JSON.parse(sections(worker.last.frame)[0]).generation, "0");
  worker.warm();
  assert(lane.status.ready);
  const ticket = lane.submit(font);
  const [header, prior] = sections(worker.last.frame);
  assert.equal(JSON.parse(header).generation, "1");
  assert.equal(prior, bytes);
  worker.reply();
  assert.equal(await ticket.result, "committed");
});

for (const [mode, fault] of [
  ["worker", w => w.onerror()],
  ["malformed", w => w.onmessage({ data: { op: "step", reply: new Uint8Array([1]) } })],
  ["wrong fence", w => w.reply({ event: "8" })],
  ["wrong bytes", w => w.reply({}, "[]", { theme: "dark" })],
  ["intents", w => w.reply({}, '[{"kind":"focus","target":"theme"}]')],
  ["refusal", w => w.reply({}, "[]", {}, "refused")],
  ["deadline", (_, timers) => timers[0].fn()],
]) {
  test("ac_web_06 warm-up fails startup once on " + mode, async t => {
    const { lane, latest, timers, log, commits, publications } = startup(t);
    const pending = [lane.submit(theme), lane.submit(size)];
    await turn();
    const worker = latest();
    worker.handshake();
    fault(worker, timers);
    const code = mode === "deadline" ? "startup_timeout" : "startup";
    assert.equal(lane.status.code, code);
    assert(worker.dead);
    worker.reply();
    timers[0].fn();
    assert.deepEqual(await Promise.all(pending.map(p => p.result)), ["superseded", "superseded"]);
    assert.deepEqual(log.map(e => [e.outcome, e.sequence]), [[code, null], [code, null], [code, null], [code, null], ["superseded", "1"], ["superseded", "2"]]);
    assert.deepEqual([lane.status.failures, commits.length, publications.length], [1, 0, 0]);
  });
}

for (const action of ["reset", "dispose", "cancel"]) {
  test("ac_web_06 warm-up during " + action + " never counts a failure", async t => {
    const { lane, latest, log, timers } = startup(t);
    const ticket = action === "cancel" && lane.submit(theme);
    await turn();
    const worker = latest();
    worker.handshake();
    assert.equal(lane.status.ready, false, "warm-up pending");
    if (ticket) {
      ticket.cancel();
      assert.equal(await ticket.result, "cancelled");
    } else lane[action]();
    if (ticket) worker.warm();
    else worker.reply();
    timers[0].fn();
    assert.equal(lane.status.ready, !!ticket);
    assert.equal(lane.status.failures, 0);
    assert.deepEqual(log.map(e => e.outcome), ticket ? ["cancelled"] : []);
    if (!ticket) assert(worker.dead);
  });
}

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

test("ac_web_13 a swapped, missing or reordered Panel record never starts the Worker", async t => {
  for (const change of [d => { d[2].events[0].goal = "SetSplit"; }, d => { d[2].initial = '{"selected":"Run"}'; },
    d => { d[2].events[0].payloads.pop(); }, d => { d[2].intents.kinds.push("focus"); }, d => { d.pop(); }, d => { d.reverse(); },
    d => { d.push({ ...d[2], id: "extra" }); }]) {
    const { lane, instances } = harness(t, true, record, undefined, undefined, "r", undefined, change);
    await turn();
    assert.equal(lane.status.code, "startup");
    assert.equal(instances.length, 0);
  }
});

test("ac_web_14 a swapped, missing or listed Selection record, or an event without its catalog, never starts the Worker", async t => {
  const listed = ['{"value":"s1"}'];
  for (const change of [d => { d[3].events[0].payloads = listed; }, d => { d[3].events[0].payloads = []; }, d => { delete d[3].events[0].payloads; },
    d => { d[3].initial = '{"row":"s1"}'; }, d => { d[3].events[0].goal = "SelectPanel"; }, d => { d[3].intents.max_per_step = 1; }, d => { d.pop(); },
    ...[0, 1, 2].map(i => d => { d[0].events[i].payloads = null; }), d => { d[1].events[0].payloads = null; }, d => { d[2].events[0].payloads = null; }]) {
    const { lane, instances } = harness(t, true, record, undefined, undefined, "r", undefined, change);
    await turn();
    assert.equal(lane.status.code, "startup", String(change));
    assert.equal(instances.length, 0);
  }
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

test("ac_web_06 deferred reset notice cannot strand later actions or submissions", async t => {
  const errors = [];
  t.mock.method(console, "error", error => errors.push(error));
  let armed = true;
  const { lane, latest } = harness(t, true, record, undefined, release =>
    new ShellLane(release, () => true, message => {
      if (message || armed === undefined) return;
      if (!armed) throw Error("reset notice");
      armed = false;
      // Overflow inside the commit notice so that reset has a busy notice to clear.
      for (let i = 0; i < 9; i++) lane.submit(theme);
      lane.reset();
      lane.reset();
    }));
  await turn();
  latest().ready();
  const refused = lane.submit(theme);
  latest().reply({}, "[]", { theme: "light" });
  assert.equal(await refused.result, "refused");
  const first = lane.submit(theme);
  latest().reply();
  assert.equal(await first.result, "committed");
  assert.equal(lane.status.epoch, "2");
  assert.equal(errors[0].message, "reset notice");
  armed = undefined;
  const next = lane.submit(font);
  await turn();
  latest().ready();
  latest().reply();
  assert.equal(await next.result, "committed");
});

test("ac_web_06 manifest identity and all hashes precede Worker creation", async t => {
  for (const key of ["shell_table", "worker", "release_id", "shell-table.json", "shell-worker.mjs",
    "releases/r/shell-table-t.json", "releases/r/shell-worker-w.mjs"]) {
    const { lane, instances } = harness(t, true, record, undefined, release => {
      const manifest = release.manifest;
      if (key === "worker") manifest.workers.shell = "wrong";
      else if (key in manifest) manifest[key] = "wrong";
      else {
        assert(key in manifest.sha256);
        manifest.sha256[key] = "wrong";
      }
      return new ShellLane(release, () => true, () => {});
    });
    await turn();
    assert.equal(instances.length, 0, key);
    assert.equal(lane.status.code, "startup", key);
    assert.equal(lane.status.failures, 1);
  }
});
