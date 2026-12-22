import assert from "node:assert/strict";
import test from "node:test";
import { settingsAdapter } from "./adapter.ts";
import { yieldOnce } from "./stage1.ts";
import { replay, session } from "./state.ts";
import { harness, theme, font, turn } from "./tests/shell-harness.mjs";

async function setup(t, accept = true) {
  const host = session();
  const events = [];
  const h = harness(t, true, undefined, undefined, release => settingsAdapter(release, { subscribe: host.subscribe, dispatch(event) {
    events.push(event);
    return accept && host.dispatch(event);
  } }, () => {}));
  await turn();
  h.latest().ready();
  const snapshots = [];
  h.lane.subscribe(value => snapshots.push(value));
  return { ...h, host, events, snapshots };
}

test("ac_web_07 ordered immutable publication including unchanged and reentrant changes", async t => {
  const { lane, latest, snapshots, events } = await setup(t);
  const order = [];
  let next;
  lane.subscribe(value => {
    order.push("a" + value.theme);
    if (value.theme === "dark" && !next) next = lane.submit(theme);
  });
  lane.subscribe(value => order.push("b" + value.theme));
  const first = lane.submit(theme);
  const duplicate = latest().reply();
  duplicate();
  assert.equal(await first.result, "committed");
  assert.equal(events.length, 1);
  latest().reply();
  assert.equal(await next.result, "committed");
  assert.equal(snapshots.length, 3);
  assert.ok(snapshots.every(Object.isFrozen));
  assert.deepEqual(order, ["asystem", "bsystem", "adark", "bdark", "adark", "bdark"]);
});

test("ac_web_07 synchronous edit fences old completion while shell waits", async t => {
  const { lane, latest, host } = await setup(t);
  let state;
  host.subscribe(value => state = value);
  const send = event => assert.equal(host.dispatch(event), true);
  send({ kind: "open", shared: false, hint: true });
  // finding_6: keep the preflight report visible right up to the edit.
  send({ kind: "explicit", operation: "Run" });
  assert.equal(state.active.kind, "Check");
  const { epoch, revision, generation, requestId } = state.active;
  const finish = { kind: "finish", epoch, revision, generation, requestId, report: requestId,
    status: "Check finished", problems: false };
  send(finish);
  assert.equal(state.active.kind, "Run");
  const old = state.active.requestId;
  const pending = lane.submit(theme);
  assert.equal(state.check, requestId);
  send({ kind: "edit", modified: true, undo: false });
  assert.equal(state.revision, String(Number(revision) + 1));
  assert.equal(state.check, "");
  host.dispatch({ ...finish, requestId: old, report: old, status: "Run finished" });
  assert.equal(state.run, "");
  assert.equal(state.check, "");
  latest().reply();
  assert.equal(await pending.result, "committed");
  assert.equal(state.settings.theme, "dark");
  assert.equal(state.check, "");
});

test("ac_web_07 waiting and active cancellation preserve one survivor", async t => {
  for (const active of [false, true]) {
    const { lane, latest, timers, events, snapshots } = await setup(t);
    const worker = latest();
    const first = lane.submit(theme);
    const second = lane.submit(font);
    const retired = active ? timers.slice() : [];
    const cancelled = active ? first : second;
    cancelled.cancel();
    assert.equal(await cancelled.result, "cancelled");
    if (active) {
      await turn();
      latest().ready();
      worker.reply();
      // finding_10: let retired watchdogs resume before the survivor replies.
      for (const timer of retired) timer.fn();
      await yieldOnce();
      assert.equal(latest().dead, undefined);
    }
    latest().reply()();
    assert.equal(await (active ? second : first).result, "committed");
    assert.equal(events.length, 1);
    assert.equal(snapshots.length, 2);
    assert.equal(snapshots[1].theme, active ? "system" : "dark");
  }
});

test("ac_web_07 refusal and disposal never publish or forward intents", async t => {
  for (const mode of ["field", "intent", "host", "dispose"]) {
    const { lane, latest, events, snapshots } = await setup(t, mode !== "host");
    let status;
    lane.status.subscribe(value => status = value);
    const pending = lane.submit(theme);
    assert.equal(status.pending, 1);
    if (mode === "dispose") lane.dispose();
    latest().reply({}, mode === "intent" ? '[{"kind":"Run"}]' : "[]", mode === "field" ? { font: "Menlo" } : {})();
    assert.equal(await pending.result, mode === "dispose" ? "superseded" : "refused");
    if (mode !== "dispose") assert.deepEqual(status, { pending: 0, failure: "refused" });
    assert.equal(events.length, Number(mode === "host"));
    assert.equal(snapshots.length, 1);
  }
});

test("ac_web_07 finding_1 panel changes fence old work and preserve unrelated fields", async t => {
  const { host, lane, latest, snapshots } = await setup(t);
  const worker = latest();
  const stale = lane.submit(theme);
  assert.ok(host.dispatch({ kind: "settings", font: "Menlo", size: "24", theme: "system" }));
  worker.reply();
  assert.equal(await stale.result, "superseded");
  const fresh = lane.submit(theme);
  await turn();
  latest().ready();
  latest().reply();
  assert.equal(await fresh.result, "committed");
  assert.deepEqual(snapshots.at(-1), { theme: "dark", font: "Menlo", size: "24" });
  let current;
  host.subscribe(state => current = state.settings)();
  assert.deepEqual(current, { theme: "dark", font: "Menlo", size: 24 });
});

test("ac_web_07 finding_2 reentrant cancel reset and disposal during commit", async t => {
  for (const action of ["cancel", "reset", "dispose"]) {
    const { host, lane, latest, snapshots } = await setup(t);
    const request = lane.submit(theme);
    let later;
    host.subscribe(state => {
      if (!later && state.settings.theme === "dark") {
        if (action === "cancel") request.cancel();
        else lane[action]();
        later = lane.submit(font);
      }
    });
    latest().reply();
    assert.equal(await request.result, "committed");
    assert.deepEqual(snapshots.map(value => value.theme), ["system", "dark"]);
    if (action === "dispose") {
      assert.equal(await later.result, "superseded");
    } else {
      await turn();
      if (action === "reset") latest().ready();
      latest().reply();
      assert.equal(await later.result, "committed", action);
      assert.equal(snapshots.at(-1).font, "Menlo");
    }
  }
});

test("ac_web_07 finding_3 finding_7 throwing listeners cannot interrupt commit or drain", async t => {
  const { host, lane, latest } = await setup(t);
  const errors = [];
  t.mock.method(console, "error", error => errors.push(error));
  const fail = () => { throw Error("subscriber"); };
  host.subscribe(state => { if (state.settings.theme === "dark") fail(); });
  lane.subscribe(value => { if (value.theme === "dark") fail(); });
  const seen = [];
  lane.subscribe(value => seen.push(value.font));
  const first = lane.submit(theme);
  const second = lane.submit(font);
  latest().reply();
  assert.equal(await first.result, "committed");
  latest().reply();
  assert.equal(await second.result, "committed");
  assert.deepEqual(seen, ["monospace", "monospace", "Menlo"]);
  assert.equal(errors.length, 4);
});

test("ac_web_07 finding_8 status publication serializes nested submissions", async t => {
  const { lane, latest } = await setup(t);
  let second;
  lane.status.subscribe(({ pending }) => {
    if (pending === 1 && !second) second = lane.submit(font);
  });
  const seen = [];
  lane.status.subscribe(value => seen.push(value.pending));
  const first = lane.submit(theme);
  assert.deepEqual(seen, [0, 1, 2]);
  latest().reply();
  await first.result;
  latest().reply();
  await second.result;
  assert.deepEqual(seen, [0, 1, 2, 1, 0]);
});

test("ac_web_07 finding_9 duplicate callback registrations unsubscribe independently", async t => {
  const { lane, latest } = await setup(t);
  const seen = [];
  const a = () => seen.push("a");
  lane.subscribe(a);
  lane.subscribe(() => seen.push("b"));
  lane.subscribe(a)();
  const request = lane.submit(theme);
  latest().reply();
  await request.result;
  assert.deepEqual(seen, ["a", "b", "a", "a", "b"]);
});

test("ac_web_07 fallback changes in one store delivery compose and replay", async t => {
  const host = session();
  let accept = true;
  const { lane, latest } = harness(t, true, undefined, undefined,
    release => settingsAdapter(release, { ...host, dispatch: (...args) => accept && host.dispatch(...args) }, () => {}));
  await turn();
  latest().ready();
  for (let i = 0; i < 3; i++) {
    const ticket = lane.submit(theme);
    latest().reply({}, '["persist"]');
    assert.equal(await ticket.result, "refused");
  }
  const snapshots = [];
  lane.subscribe(value => snapshots.push(value));
  let live, changed = false;
  host.subscribe(state => {
    live = state.settings;
    if (state.epoch === "1" && !changed) {
      changed = true;
      lane.change(theme);
      lane.change(font);
    }
  });
  assert(host.dispatch({ kind: "reset" }));
  const dark = { theme: "dark", size: "16", font: "monospace" };
  assert.deepEqual(snapshots.slice(1), [dark, { ...dark, font: "Menlo" }]);
  assert.deepEqual(live, { ...snapshots.at(-1), size: 16 });
  assert.deepEqual(replay(host.log).settings, live);
  accept = false;
  lane.change({ kind: "set_size", value: "24" });
  accept = true;
  lane.change(font);
  assert.deepEqual(snapshots.slice(2), [snapshots[2], snapshots[2]]);
  assert.deepEqual(replay(host.log).settings, { ...dark, font: "Menlo", size: 16 });
});

for (const mode of ["synchronize", "two resets"]) {
  test("ac_web_07 deferred boundary preserves later work on " + mode, async t => {
    const { host, lane, latest, snapshots } = await setup(t);
    const original = lane.submit(theme);
    let earlier, later;
    host.subscribe(({ settings }) => {
      if (settings.theme !== "dark" || later) return;
      if (!earlier) {
        if (mode === "two resets") lane.reset();
        earlier = lane.submit(theme);
        if (mode === "synchronize") {
          host.dispatch({ kind: "settings", ...settings, size: "24" });
          return;
        }
        lane.reset();
      }
      later = lane.submit(font);
    });
    latest().reply();
    assert.equal(await original.result, "committed");
    assert.equal(await earlier.result, "superseded");
    await turn();
    latest().ready();
    latest().reply();
    assert.equal(await later.result, "committed");
    assert.deepEqual(snapshots.at(-1), { theme: "dark", font: "Menlo", size: mode === "synchronize" ? "24" : "16" });
  });
}

test("ac_web_07 failure survives waiting work and cancellation until commit", async t => {
  for (const count of [1, 8]) {
    const { lane, latest } = await setup(t);
    let status;
    lane.status.subscribe(value => status = value);
    if (count === 8) {
      for (let i = 0; i < 2; i++) {
        const step = lane.submit(theme);
        latest().reply({}, '["persist"]');
        assert.equal(await step.result, "refused");
      }
    }
    const active = lane.submit(theme);
    const waiting = Array.from({ length: count }, () => lane.submit(font));
    if (count === 1) latest().onerror();
    else latest().reply({}, '["persist"]');
    const failure = count === 1 ? "failed" : "refused";
    assert.equal(await active.result, failure);
    for (const ticket of waiting) assert.equal(await ticket.result, "superseded");
    assert.deepEqual(status, { pending: 0, failure });
    if (count === 1) {
      const fresh = lane.submit(font);
      const cancelled = lane.submit(theme);
      assert.deepEqual(status, { pending: 2, failure });
      cancelled.cancel();
      assert.equal(await cancelled.result, "cancelled");
      assert.deepEqual(status, { pending: 1, failure });
      await turn();
      latest().ready();
      latest().reply();
      assert.equal(await fresh.result, "committed");
      assert.equal(status.failure, undefined);
    }
  }
});

function mixed(t) {
  const host = session();
  const notices = [];
  const h = harness(t, true, undefined, undefined, release => settingsAdapter(release, host, m => notices.push(m)));
  return { ...h, host, notices };
}

for (const layout of [true, false]) {
  test("shell isolates three refusals and drains the other record in order " + layout, async t => {
    const { lane, latest, host, notices } = mixed(t);
    await turn();
    latest().ready();
    const fail = () => layout ? lane.layout.submit(99) : lane.submit(theme).result;
    const other = () => layout ? lane.submit(font).result : lane.layout.submit(0);
    for (const value of [71, 99]) {
      const ticket = fail();
      latest().reply({}, "[]", layout ? { split: value } : { theme: "light" });
      assert.equal(await ticket, "refused");
    }
    const before = notices.length;
    const success = other();
    latest().reply();
    assert.equal(await success, "committed");
    assert.equal(notices.length, before, "a commit cannot repeat the other failure");
    const requests = [fail(), other(), fail(), other()];
    latest().reply({}, "[]", layout ? { split: 69 } : { theme: "light" });
    latest().reply();
    latest().reply();
    assert.deepEqual(await Promise.all(requests), ["refused", "committed", "superseded", "committed"]);
    assert.equal(notices.length, before + 1, "only the new refusal announces");
    assert.equal(lane.layout.diagnostics.disabled, layout);
    assert.equal(lane.diagnostics.disabled, !layout);
    const failed = other();
    latest().onerror();
    assert.equal(await failed, "failed");
    const next = other();
    await turn();
    latest().ready();
    assert.equal(latest().messages.length, 3, "init, one enabled warm-up and one submission");
    latest().reply();
    assert.equal(await next, "committed");
    const state = replay(host.log);
    assert.equal(state.recovery.disabled, !layout);
    assert.equal(state.layoutRecovery.disabled, layout);
  });
}

test("mixed FIFO, immutable layout snapshots and two-record checkpoint", async t => {
  const { lane, latest, host, notices } = mixed(t);
  await turn();
  latest().ready();
  const values = [];
  lane.layout.subscribe(value => { assert(Object.isFrozen(value)); values.push(value.split); });
  const work = [lane.layout.submit(100), lane.submit(theme).result, lane.layout.submit(0)];
  for (const request of work) {
    latest().reply();
    assert.equal(await request, "committed");
  }
  assert.deepEqual(values, [55, 70, 30]);
  assert.deepEqual(host.log.events.map(e => e.shell.record), ["layout", "settings", "layout"]);
  for (let i = 0; i < 1010; i++) assert(host.dispatch({ kind: "reset" }));
  for (const state of [host.log.checkpoint, replay(host.log)]) {
    assert.equal(state.settings.theme, "dark");
    assert.equal(state.split, 30);
    assert.equal(state.recovery.failures, 0);
    assert.equal(state.layoutRecovery.failures, 0);
  }

  const settings = lane.submit(font);
  latest().reply({}, "[]", { theme: "light" });
  assert.equal(await settings.result, "refused");
  const layout = lane.layout.submit(55);
  latest().reply({}, "[]", { split: 71 });
  assert.equal(await layout, "refused");
  assert.equal(notices.at(-1), "Layout wasn't changed. Your previous layout is still active.");
  const restored = lane.layout.submit(55);
  latest().reply();
  assert.equal(await restored, "committed");
  assert.equal(notices.at(-1), "");

  const interrupted = [lane.layout.submit(60), lane.submit(font).result, lane.layout.submit(65)];
  latest().onerror();
  assert.deepEqual(await Promise.all(interrupted), ["failed", "superseded", "superseded"]);
  assert.equal(lane.diagnostics.failures, 1);
  assert.equal(lane.layout.diagnostics.failures, 1);
});
