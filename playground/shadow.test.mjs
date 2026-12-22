import { readFileSync } from "node:fs";
import assert from "node:assert/strict";
import test from "node:test";
import { settingsAdapter } from "./adapter.ts";
import { harness, theme, turn, stepReply } from "./tests/shell-harness.mjs";
import { replay, session } from "./state.ts";
import { initial } from "./shell.ts";
import { sections } from "./stage1.ts";
import { settingsDomain, settingsParity, missingFallbackFont, generated, missingCommitRefusal, mutants, shadow } from "./tests/shadow.mjs";

const goal = {
  program: { release: "r", digest: "t" },
  calls: 0,
  step(request, warmup) {
    if (!warmup) this.calls++;
    return stepReply(request);
  }
};

test("shadow schedules and negative controls", async () => {
  const host = session();
  const program = goal.program;
  host.recordShell({ record: "settings", sequence: "1", program, outcome: "timeout" });
  assert(host.dispatch({ kind: "reset" }));
  assert.deepEqual(replay(host.log).recoveries.settings, { failures: 1, disabled: false, program });
  assert.deepEqual(generated(17), generated(17));
  await mutants(goal);
  await assert.rejects(shadow(goal, { sessions: { appearance: [] } }), /recovery/);
  await assert.rejects(shadow(goal, { sessions: { appearance: [], recovery: [] } }), /incomplete schedule/);
  await assert.rejects(shadow({ ...goal, step: request => goal.step(request) }), /current goal evidence/);
  const corpus = JSON.parse(readFileSync(new URL("./tests/shadow.json", import.meta.url)));
  corpus.sessions.recovery = corpus.sessions.appearance;
  await assert.rejects(shadow(goal, corpus), /timeout/);
  await shadow(goal);
});

test("shadow startup attempts count once through adapter settlement", async t => {
  const host = session();
  const { lane, timers, latest } = harness(t, true, undefined, undefined,
    release => settingsAdapter(release, host, () => {}));
  await turn();
  latest().onerror();
  latest().onerror();
  const first = lane.submit(theme);
  await turn();
  latest().ready({ role: "wrong" });
  assert.equal(await first.result, "superseded");
  const second = lane.submit(theme);
  await turn();
  timers.at(-1).fn();
  timers.at(-1).fn();
  assert.equal(await second.result, "superseded");
  assert.deepEqual(host.log.events.filter(e => e.shell.record === "layout").map(e => e.shell.attempt), ["1", "2", "3"]);
  const entries = host.log.events.filter(e => e.shell.record === "settings").map(({ shell }) => [shell.outcome, shell.attempt, shell.sequence]);
  assert.deepEqual(entries, [["startup", "1", null], ["handshake", "2", null], ["superseded", undefined, "1"],
    ["startup_timeout", "3", null], ["superseded", undefined, "2"]]);
  assert.equal(lane.diagnostics.failures, 3);
  assert.deepEqual(replay(host.log).recoveries.settings, { failures: 3, disabled: true, attempt: "3", program: goal.program });
});

test("shadow replay copies bounded identities and projections and keeps disablement until reload", () => {
  const host = session();
  const base = { record: "settings", sequence: "1", program: { ...goal.program } };
  const refused = { ...base, outcome: "refused_commit", candidate: "DRAFT" };
  assert(host.recordShell(refused));
  refused.outcome = "committed";
  refused.program.digest = "changed";
  assert(!JSON.stringify(host.log).includes("DRAFT"));
  assert.deepEqual(replay(host.log).recoveries.settings, { failures: 1, disabled: false, program: goal.program });
  for (const field of ["release", "digest"]) {
    assert.equal(host.recordShell({ ...base, outcome: "timeout",
      program: { ...goal.program, [field]: "x".repeat(262144) } }), false);
  }
  const projection = { theme: "dark", font: "Menlo", size: "24", candidate: "DRAFT" };
  const commit = { ...base, program: goal.program, sequence: "2", outcome: "committed", projection };
  assert(host.dispatch({ kind: "settings", theme: projection.theme, font: projection.font, size: projection.size }, commit));
  projection.theme = "system";
  assert(!JSON.stringify(host.log).includes("DRAFT"));
  assert.equal(replay(host.log).settings.theme, "dark");
  for (let i = 0; i < 1000; i++) assert(host.recordShell({ ...base, outcome: "overflow", sequence: null }));
  assert.equal(host.log.checkpoint.settings.theme, "dark");
  const failed = { ...base, sequence: null, outcome: "startup", attempt: "1" };
  assert(host.recordShell(failed));
  assert.equal(host.recordShell(failed), false);
  for (const sequence of ["3", "4"]) assert(host.recordShell({ ...base, outcome: "worker", sequence }));
  assert(host.dispatch({ kind: "settings", ...dark, theme: "system" }));
  assert(host.dispatch({ kind: "reset" }));
  for (const outcome of ["cancelled", "superseded", "overflow"]) {
    assert(host.recordShell({ ...base, outcome, sequence: outcome === "overflow" ? null : outcome === "cancelled" ? "5" : "6" }));
  }
  assert.equal(host.recordShell(commit), false);
  assert.equal(replay(host.log).settings.theme, "system");
  assert.equal(replay(host.log).recoveries.settings.failures, 3);
  assert(replay(host.log).recoveries.settings.disabled);
  assert(session().dispatch({ kind: "settings", ...dark }, committed));
});

test("oversized checkpoint cannot interrupt Worker fault settlement", async t => {
  const host = session();
  const { lane, latest } = harness(t, true, undefined, undefined,
    release => settingsAdapter(release, host, () => {}));
  await turn();
  const worker = latest();
  worker.ready();
  const ticket = lane.submit(theme);
  for (let i = 0; i < 3079; i++) {
    if (!host.dispatch({ kind: "demo_activate", demo: "d" + String(i).padStart(31, "0") })) break;
  }
  worker.onerror();
  assert(worker.dead);
  assert.equal(await ticket.result, "failed");
  assert(host.counts.refused > 0);
  assert(Buffer.byteLength(JSON.stringify(host.log)) <= 262144);
  assert.equal(replay(host.log).recoveries.settings.failures, 1);
});

const timeout = { record: "settings", program: goal.program, sequence: "1", outcome: "timeout" };
const dark = { theme: "dark", font: "Menlo", size: "24" };
const committed = { ...timeout, outcome: "committed", sequence: "2", projection: dark };

test("ac_web_14 four records' recoveries keep the capped log within its limit", () => {
  const host = session();
  const program = { release: "r".repeat(128), digest: "d".repeat(128) };
  let sequence = 0;
  for (const [record, projection, event] of [["settings", dark, { kind: "settings", ...dark }], ["layout", { split: 40 }, { kind: "split", split: "40" }],
    ["panel", { selected: "Run", requirement: "0" }, { kind: "select", panel: "Run", requirement: "0" }],
    ["selection", { row: "s18446744073709551615" }, { kind: "select_row", row: "s18446744073709551615" }]]) {
    assert(host.dispatch(event, { record, program, sequence: String(++sequence), outcome: "committed", projection }));
    for (let i = 0; i < 3; i++) {
      assert(host.recordShell({ record, program, sequence: null, outcome: "startup_timeout", attempt: String(10n ** 19n + BigInt(i)) }));
    }
  }
  // Fill the state to the cap with ever shorter ids, then evict every event so that the checkpoint holds all of it.
  let filled = 0;
  for (let length = 32; length > 4; length--) {
    while (host.dispatch({ kind: "demo_activate", demo: "d" + (filled++).toString(36).padStart(length - 1, "0") }));
  }
  assert(host.counts.refused >= 28);
  for (let i = 0; i < 1001; i++) host.dispatch({ kind: "require_panel", panel: i % 2 ? "Lock" : "Code" });
  assert.deepEqual(Object.values(host.log.checkpoint.recoveries).map(({ failures, disabled }) => [failures, disabled]), Array(4).fill([3, true]));
  const bytes = Buffer.byteLength(JSON.stringify(host.log));
  assert(bytes > 262144 - 4096 && bytes <= 262144, String(bytes));
});

test("duplicate terminal outcomes after out-of-order cancellation", () => {
  const host = session();
  assert(host.recordShell({ ...timeout, sequence: "3", outcome: "cancelled" }));
  assert(host.recordShell(timeout));
  assert(!host.recordShell(timeout));
  assert(!host.recordShell(timeout));
  assert(host.dispatch({ kind: "settings", ...dark }, committed));
  assert(!host.dispatch({ kind: "settings", ...dark }, committed));
  assert.equal(replay(host.log).recoveries.settings.failures, 0);
});

test("recordShell rejects projection without live dispatch", () => {
  const host = session();
  assert(!host.recordShell(committed));
  assert.equal(replay(host.log).settings.theme, "system");
});

test("unchanged fallback publishes once per dispatch", async t => {
  const host = session();
  const { lane, latest } = harness(t, true, undefined, undefined,
    release => settingsAdapter(release, host, () => {}));
  await turn();
  latest().ready();
  for (let i = 0; i < 3; i++) {
    const ticket = lane.submit(theme);
    latest().reply({}, '["persist"]');
    assert.equal(await ticket.result, "refused");
  }
  const snapshots = [];
  lane.subscribe(value => snapshots.push(value));
  for (let i = 0; i < 2; i++) assert(host.dispatch({ kind: "settings", ...dark }));
  host.dispatch({ kind: "reset" });
  assert.equal(lane.diagnostics.generation, "2");
  assert.deepEqual(snapshots.slice(1), [dark, dark]);
});

test("logging failure cannot interrupt Worker fault settlement", async t => {
  const host = { ...session(), recordShell() { throw Error("log unavailable"); } };
  const { lane, latest } = harness(t, true, undefined, undefined,
    release => settingsAdapter(release, host, () => {}));
  await turn();
  const worker = latest();
  worker.ready();
  const ticket = lane.submit(theme);
  worker.onerror();
  assert(worker.dead);
  assert.equal(await ticket.result, "failed");
});

test("shadow detects missing commit refusal logging", () => missingCommitRefusal(goal));

test("settings domain and reset in shadow", async () => {
  const before = goal.calls;
  await assert.rejects(settingsDomain(goal, [], true), /reduction before refusal/);
  await settingsDomain(goal);
  assert.equal(goal.calls - before, 48);
});

test("ac_web_08 shadow rejects a dropped fallback font change", () => missingFallbackFont(goal));

test("ac_web_09 slow first evaluation warms up once before 1048 comparisons", async () => {
  const domain = [];
  await settingsDomain(goal, domain);
  const events = [...Array(1000).fill([initial, "set_theme", '{"value":"system"}']), ...domain];
  const entries = events.map(([state, kind, payload]) => ({ demo: "settings", kind, state, payload, intents: "[]",
    next_state: JSON.stringify({ ...JSON.parse(state), [kind.slice(4)]: JSON.parse(payload).value }) }));
  let calls = 0, warmups = 0, pending;
  const slow = {
    ...goal,
    start() {}, stop() {},
    post(request, warmup) {
      const header = JSON.parse(sections(request)[0]);
      assert.equal(header.event, String(calls), "first request must be event zero");
      if (warmup) warmups++;
      const elapsed = calls++ === 0 ? 150 : 1;
      assert(elapsed <= (warmup ? 30000 : 100), "first evaluation exceeded step deadline");
      pending = stepReply(request);
    },
    step() { return pending; }
  };
  assert.equal((await settingsParity(slow, entries, domain)).compared, 1048);
  assert.equal(warmups, 1);
  assert.equal(calls, 1049);
});
