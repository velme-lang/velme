import assert from "node:assert/strict";
import test from "node:test";
import { settingsAdapter } from "./adapter.ts";
import { sections, yieldOnce } from "./stage1.ts";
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
    assert.equal(latest().messages.length, 4, "init, two enabled warm-ups and one submission");
    latest().reply();
    assert.equal(await next, "committed");
    const state = replay(host.log);
    assert.equal(state.recoveries.settings.disabled, !layout);
    assert.equal(state.recoveries.layout.disabled, layout);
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
    assert.equal(state.recoveries.settings.failures, 0);
    assert.equal(state.recoveries.layout.failures, 0);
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

const payloadOf = worker => sections(worker.last.frame).slice(1).map(JSON.parse);

test("ac_web_13 mixed FIFO over three records with immutable panel snapshots and one checkpoint", async t => {
  const { lane, latest, host } = mixed(t);
  await turn();
  latest().ready();
  const values = [];
  lane.panel.subscribe(value => { assert(Object.isFrozen(value)); values.push(value.selected); });
  const work = [lane.panel.submit("Trace", "0"), lane.layout.submit(100), lane.panel.submit("Lock", "0"), lane.submit(theme).result,
    lane.panel.submit("Lock", "0")];
  const sent = [];
  for (const request of work) {
    sent.push(payloadOf(latest()));
    latest().reply();
    assert.equal(await request, "committed");
  }
  assert.deepEqual(values, ["Check", "Trace", "Lock", "Lock"]);
  assert.deepEqual([sent[0], sent[2], sent[4]], [[{ selected: "Check" }, { value: "Trace" }],
    [{ selected: "Trace" }, { value: "Lock" }], [{ selected: "Lock" }, { value: "Lock" }]], "the goal never sees the requirement");
  assert.deepEqual(host.log.events.map(e => e.shell.record), ["panel", "layout", "panel", "settings", "panel"]);
  assert.deepEqual(host.log.events[0].shell.projection, { selected: "Trace", requirement: "0" });
  assert.equal(lane.panel.diagnostics.generation, "3");
  const program = { release: "r", digest: "t" };
  for (let i = 0; i < 1010; i++) assert(host.dispatch({ kind: "reset" }));
  for (const state of [host.log.checkpoint, replay(host.log)]) {
    assert.deepEqual([state.settings.theme, state.split, state.selected, state.required], ["dark", 70, "Lock", "Code"]);
    const clear = { failures: 0, disabled: false, program };
    assert.deepEqual(state.recoveries, { panel: clear, layout: clear, settings: clear });
  }
  assert.equal(replay(host.log).requirement, "1010");
});

for (const disabled of [false, true]) {
  test("ac_web_13 a requirement outranks only earlier selections, fallback " + disabled, async t => {
    const { lane, latest, host } = mixed(t);
    let state;
    host.subscribe(value => state = value);
    await turn();
    latest().ready();
    if (disabled) for (let i = 0; i < 3; i++) {
      const failed = lane.panel.submit("Trace", "0");
      latest().reply({}, '["persist"]');
      assert.equal(await failed, "refused");
    }
    const commit = async (tab, requirement, during) => {
      if (disabled) during?.();
      const request = lane.panel.submit(tab, requirement);
      if (!disabled) {
        during?.();
        latest().reply();
      }
      assert.equal(await request, "committed");
      assert.deepEqual(replay(host.log), { ...state, recoveries: replay(host.log).recoveries });
    };
    const moves = [() => host.dispatch({ kind: "open", shared: false, hint: false }), () => host.dispatch({ kind: "gallery" }),
      ...["Preview", "Lock", "Code"].map(panel => () => host.dispatch({ kind: "require_panel", panel })),
      () => host.dispatch({ kind: "explicit", operation: "Run" })];
    for (const move of moves) {
      const before = state.requirement;
      await commit("Trace", before, move);
      assert.equal(state.selected, "Trace");
      assert.equal(state.requirement, String(BigInt(before) + 1n));
      assert(state.required, "an earlier selection commits underneath");
      await commit("Lock", state.requirement);
      assert.deepEqual([state.selected, state.required], ["Lock", undefined]);
    }
  });
}

for (const broken of ["settings", "layout", "panel"]) {
  test("ac_web_13 three failures of " + broken + " leave the other records on Velme and fallback waits for a new action", async t => {
    const { lane, latest, host, notices } = mixed(t);
    await turn();
    latest().ready();
    const submit = { settings: () => lane.submit(theme).result, layout: () => lane.layout.submit(99), panel: () => lane.panel.submit("Run", "0") };
    const diagnostics = { settings: () => lane.diagnostics, layout: () => lane.layout.diagnostics, panel: () => lane.panel.diagnostics };
    const others = Object.keys(submit).filter(id => id !== broken);
    for (let i = 0; i < 2; i++) {
      const failed = submit[broken]();
      latest().reply({}, '["persist"]');
      assert.equal(await failed, "refused");
    }
    const requests = [submit[broken](), submit[others[0]](), submit[broken](), submit[others[1]]()];
    latest().reply({}, '["persist"]');
    latest().reply();
    latest().reply();
    assert.deepEqual(await Promise.all(requests), ["refused", "committed", "superseded", "committed"]);
    for (const id of Object.keys(submit)) assert.equal(diagnostics[id]().disabled, id === broken);
    assert.equal(notices.some(message => /built-in/.test(message)), false, "pending work never reaches the fallback");
    assert.equal(host.log.events.some(e => e.shell?.outcome === "fallback"), false);
    for (const id of others) {
      const next = submit[id]();
      latest().reply();
      assert.equal(await next, "committed");
    }
    if (broken !== "panel") return;
    const steps = latest().messages.length;
    assert.equal(await lane.panel.submit("Preview", "0"), "committed");
    assert.equal(latest().messages.length, steps, "the fallback posts no step");
    assert.equal(notices.at(-1), "Using built-in tabs until reload.");
    assert.deepEqual(host.log.events.at(-1).shell, { record: "panel", sequence: null, program: { release: "r", digest: "t" },
      outcome: "fallback", projection: { selected: "Preview", requirement: "0" } });
    assert.equal(replay(host.log).selected, "Preview");
    assert.equal(lane.panel.diagnostics.bytes, '{"selected":"Preview"}');
    assert.equal(replay(host.log).recoveries.panel.disabled, true);
  });
}

test("ac_web_13 the lane leaves panel outcomes to the page and a commit clears its notice", async t => {
  const { lane, latest, notices } = mixed(t);
  const panelNotice = "Panel wasn't changed. Your previous panel is open again.";
  await turn();
  latest().ready();
  const active = lane.panel.submit("Run", "0");
  const waiting = Array.from({ length: 8 }, () => lane.panel.submit("Lock", "0"));
  assert.equal(await lane.panel.submit("Trace", "0"), "overflow");
  latest().onerror();
  assert.equal(await active, "failed");
  assert.deepEqual(await Promise.all(waiting), Array(8).fill("superseded"));
  assert.deepEqual(notices, [], "only the page knows which action was the latest");
  lane.panel.returned();
  assert.deepEqual(notices, [panelNotice]);
  const next = lane.panel.submit("Run", "0");
  await turn();
  latest().ready();
  latest().reply();
  assert.equal(await next, "committed");
  assert.deepEqual(notices, [panelNotice, ""]);
});

const failures = {
  settings: "Settings weren’t changed. Your previous settings are still active.",
  layout: "Layout wasn't changed. Your previous layout is still active.",
  panel: "Panel wasn't changed. Your previous panel is open again.",
};

for (const [cause, stops] of [["settings", "a step"], ["layout", "a step"], ["settings", "the start"]]) {
  test("ac_web_13 a fault that stops " + stops + " of " + cause + " and a waiting tab announces both", async t => {
    const { lane, latest, notices } = mixed(t);
    await turn();
    const step = stops === "a step";
    if (step) latest().ready();
    const active = cause === "settings" ? lane.submit(theme).result : lane.layout.submit(40);
    const tab = lane.panel.submit("Trace", "0");
    latest().onerror();
    assert.deepEqual(await Promise.all([active, tab]), step ? ["failed", "superseded"] : ["superseded", "superseded"]);
    lane.panel.returned();
    const both = failures[cause] + " " + failures.panel;
    assert.deepEqual(notices, [failures[cause], both]);
    const next = lane.panel.submit("Trace", "0");
    await turn();
    latest().ready();
    latest().reply({}, '["persist"]');
    assert.equal(await next, "refused");
    lane.panel.returned();
    assert.deepEqual(notices, [failures[cause], both, failures.panel], "a later failure stands alone");
    const last = lane.panel.submit("Trace", "0");
    latest().reply();
    assert.equal(await last, "committed");
    assert.deepEqual(notices, [failures[cause], both, failures.panel, ""]);
  });
}

for (const broken of ["settings", "layout", "panel"]) {
  test("ac_web_13 a built-in change of " + broken + " ends its earlier failure notice", async t => {
    const { lane, latest, notices } = mixed(t);
    await turn();
    latest().ready();
    const submit = { settings: () => lane.submit(theme).result, layout: () => lane.layout.submit(40), panel: () => lane.panel.submit("Run", "0") };
    for (let i = 0; i < 3; i++) {
      const failed = submit[broken]();
      latest().reply({}, '["persist"]');
      assert.equal(await failed, "refused");
      if (broken === "panel") lane.panel.returned();
    }
    if (broken === "settings") lane.change(theme);
    else assert.equal(await submit[broken](), "committed");
    const other = broken === "settings" ? "layout" : "settings";
    const work = Array.from({ length: 10 }, submit[other]);
    assert.equal(await work[9], "overflow");
    lane.reset();
    assert.deepEqual(await Promise.all(work.slice(0, 9)), Array(9).fill("superseded"));
    const name = { settings: "settings", layout: "layout", panel: "tabs" }[broken];
    assert.deepEqual(notices, [...Array(3).fill(failures[broken]), "Using built-in " + name + " until reload.",
      (other === "layout" ? "Layout is" : "Settings are") + " busy. Try again after the pending changes finish.", ""]);
  });
}

test("ac_web_13 panel admission and replay keep only the tab and its requirement", async t => {
  const { lane, latest, host } = mixed(t);
  await turn();
  latest().ready();
  const steps = latest().messages.length;
  for (const [tab, requirement] of [["check", "0"], ["", "0"], ["__proto__", "0"], [undefined, "0"], ["Run", "01"], ["Run", 0], ["Run", undefined]]) {
    assert.equal(await lane.panel.submit(tab, requirement), "refused");
  }
  assert.equal(latest().messages.length, steps);
  assert.equal(host.log.events.length, 0);
  const base = { record: "panel", program: { release: "r", digest: "t" }, outcome: "committed" };
  const projection = { selected: "Run", requirement: "0", draft: "DRAFT" };
  const event = { kind: "select", panel: "Run", requirement: "0" };
  for (const bad of [{ ...projection, selected: "Lock" }, { ...projection, requirement: "1" }, { ...projection, selected: "DRAFT" }, { selected: "Run" }]) {
    assert.equal(host.dispatch(event, { ...base, sequence: "1", projection: bad }), false);
  }
  assert.equal(host.dispatch(event, { ...base, record: "layout", sequence: "1", projection: { split: 40 } }), false);
  assert(host.dispatch(event, { ...base, sequence: "1", projection }));
  assert(host.recordShell({ ...base, outcome: "refused_step", sequence: "2", candidate: "DRAFT" }));
  assert.doesNotMatch(JSON.stringify(host.log), /DRAFT/);
  assert.equal(replay(host.log).recoveries.panel.failures, 1);
});

test("ac_web_13 a tab action cancels the queued Run move even when its selection fails", async t => {
  for (const outcome of ["committed", "refused"]) {
    const { lane, latest, host } = mixed(t);
    let state;
    host.subscribe(value => state = value);
    await turn();
    latest().ready();
    const explicit = operation => assert(host.dispatch({ kind: "explicit", operation }));
    const finish = () => {
      const { epoch, revision, generation, requestId, kind } = state.active;
      assert(host.dispatch({ kind: "finish", epoch, revision, generation, requestId, status: kind + " finished", problems: false, report: requestId }));
    };
    explicit("Check");
    explicit("Run");
    const request = lane.panel.submit("Trace", state.requirement);
    assert(host.dispatch({ kind: "keep_panel" }));
    finish();
    assert.equal(state.active.runAfter, true);
    assert.equal(state.required, undefined, "the Run started first");
    latest().reply({}, outcome === "committed" ? "[]" : '["persist"]');
    assert.equal(await request, outcome);
    assert.deepEqual([state.selected, state.required], [outcome === "committed" ? "Trace" : "Check", undefined]);
    finish();
    finish();
    explicit("Run");
    assert.equal(state.required, "Run", "only that press was cancelled");
    assert.deepEqual({ ...replay(host.log), recoveries: undefined }, { ...state, recoveries: undefined });
  }
});
