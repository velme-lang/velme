import assert from "node:assert/strict";
import test from "node:test";
import { get } from "svelte/store";
import { host } from "./host.ts";
import { announce, registry, safe, step } from "./selection.ts";
import { initial, reduce, replay, session } from "./state.ts";

globalThis.window ??= { setTimeout, clearTimeout, setInterval, clearInterval };
globalThis.window.setInterval ??= setInterval;
globalThis.window.clearInterval ??= clearInterval;

const draft = { id: "p/a.velme", source: "", lock: "", artifacts: [], goal: "G", input: "{}" };
const problem = (line, message = "wrong") => ({ code: "VL0101", severity: "error", message, file: "a.velme",
  span: { line, column: 1, start: line, end: line + 1 } });
const report = problems => JSON.stringify({ status: problems.length ? "failed" : "ok", diagnostics: problems, results: [] });
const settle = async () => { for (let i = 0; i < 20; i++) await new Promise(resolve => setImmediate(resolve)); };

function page(overrides = {}) {
  const app = host({
    onReplacement() {}, onKeyChange() {}, load() {}, unload() {}, cancel() {}, async ready() {}, grant() {},
    beginBuild: async () => ({ refused: { diagnostics: [problem(2, "stale")] } }), ...overrides,
  }, "r");
  app.install(draft);
  app.edit(draft, false, false);
  return app;
}

const job = (requestId, epoch = "0", revision = "0") => ({ requestId, epoch, revision });
const selectors = rows => rows.map(row => row.selector);

test("r_web_03 a selector names one row of a current report", () => {
  const { mint, find } = registry();
  const current = { ...initial, check: "1", run: "2", preview: "3", build: "4" };
  assert.deepEqual(selectors(mint("check", job("1"), draft.id, [problem(1), problem(2), problem(3)])), ["s1", "s2", "s3"]);
  assert.deepEqual(mint("run", job("2"), draft.id, []), []);
  assert.deepEqual(selectors(mint("preview", job("3"), draft.id, [problem(1), problem(2)])), ["s4", "s5"]);
  assert.deepEqual(selectors(mint("build", job("4"), draft.id, [problem(1)])), ["s6"]);
  for (const [selector, list, index, count] of [["s1", "check", 0, 3], ["s3", "check", 2, 3], ["s4", "preview", 0, 2],
    ["s5", "preview", 1, 2], ["s6", "build", 0, 1]]) {
    assert.deepEqual(find(selector, current), { list, index, count, selector });
  }
  for (const selector of ["s0", "s7", "s18446744073709551615", "s18446744073709551616", "", "s", "s01", "s-1", "s+1", "S1", "s1 ", " s1",
    "1", "s1.0", "s1e0", "s\uff11", "s0x1", 1, null, undefined, ["s1"]]) {
    assert.equal(find(selector, current), undefined, String(selector));
  }
  // Each part of the binding retires the row on its own, and another list's report never revives it.
  for (const change of [{ check: "" }, { check: "2" }, { epoch: "1" }, { revision: "1" }]) {
    assert.equal(find("s2", { ...current, ...change }), undefined, JSON.stringify(change));
  }
  assert.equal(find("s4", { ...current, preview: "", check: "3" }), undefined);
  assert.equal(find("s4", { ...current, check: "", run: "", build: "" }).list, "preview");
  // A replacement takes new numbers, even for the same report id.
  assert.deepEqual(selectors(mint("check", job("1"), draft.id, [problem(1)])), ["s7"]);
  assert.equal(find("s1", current), undefined);
  assert.equal(find("s7", current).count, 1);
});

test("r_web_07 a problem with no place in the open file gets no selector", async () => {
  const none = { start: 0, end: 0, line: 1, column: 1 };
  const problems = [{ ...problem(1), file: "velme.lock", span: none }, problem(2), { ...problem(3), span: none },
    { ...problem(4), span: undefined }, { ...problem(5), file: "other.velme" }, { ...problem(6), file: "" },
    { ...problem(7), span: { ...none, end: 1 } }];
  const h = page({ draft: async () => report(problems) });
  h.state.dispatch({ kind: "explicit", operation: "Check" });
  await settle();
  const { rows } = h.results.get(get(h.state).check);
  assert.deepEqual(selectors(rows), [undefined, "s1", undefined, undefined, undefined, undefined, "s2"]);
  assert.deepEqual(rows.map(row => row.problem), JSON.parse(report(problems)).diagnostics, "every problem still shows");
  assert.deepEqual(h.find("s2", get(h.state)), { list: "check", index: 1, count: 2, selector: "s2" });
  // The page's own problem has no span.
  h.editInput({ ...draft, input: " ".repeat(16 * 1024 * 1024 + 1) }, false);
  h.state.dispatch({ kind: "explicit", operation: "Preview" });
  await settle();
  assert.deepEqual(selectors(h.results.get(get(h.state).preview).rows), [undefined]);
});

test("r_web_03 selectors retire with their report and never repeat", async () => {
  const h = page({ draft: async () => report([problem(1), problem(2)]) });
  const check = async () => {
    h.state.dispatch({ kind: "explicit", operation: "Check" });
    await settle();
    return h.results.get(get(h.state).check).rows.map(row => row.selector);
  };
  const live = selector => !!h.find(selector, get(h.state));
  const seen = new Set();
  for (const [name, leave] of [["edit", () => h.edit(draft, true, false)], ["reset", () => h.state.dispatch({ kind: "reset" })],
    ["gallery", () => h.state.dispatch({ kind: "gallery" })],
    ["open", () => h.state.dispatch({ kind: "open", shared: false, hint: false })],
    ["check", () => h.state.dispatch({ kind: "explicit", operation: "Check" })]]) {
    const [first, last] = await check();
    assert(live(first) && live(last), name);
    for (const selector of [first, last]) {
      assert(!seen.has(selector), selector + " repeats");
      seen.add(selector);
    }
    leave();
    assert(!live(first) && !live(last), name + " retires synchronously");
    await settle();
    assert(!live(first) && !live(last), name);
  }
  // Request ids start again after a reset. The epoch keeps the old rows dead, and the counter goes on.
  assert.equal(seen.size, 10);
});

test("r_web_03 a restart, a tab, an input edit and a tick keep the Check selection", async t => {
  // Like the controller, end the running request when Stage 0 cancels it. Its clock would otherwise keep a failed run alive.
  let cancel = () => {};
  t.after(() => cancel());
  const h = page({ cancel: () => cancel(), draft: (frame, key) => key === "check" ? Promise.resolve(report([problem(1)]))
    : new Promise((_, reject) => { cancel = () => reject(Error("cancelled")); }) });
  h.state.dispatch({ kind: "explicit", operation: "Check" });
  await settle();
  const { check } = get(h.state);
  const { rows } = h.results.get(check);
  const [{ selector }] = rows;
  assert(h.state.dispatch({ kind: "select_row", row: selector }));
  h.state.dispatch({ kind: "select", panel: "Trace", requirement: get(h.state).requirement });
  h.editInput({ ...draft, input: "1" }, true);
  h.state.dispatch({ kind: "explicit", operation: "Preview" });
  await settle();
  const { active, epoch, revision, generation } = get(h.state);
  assert.equal(active.kind, "Preview");
  h.state.dispatch({ kind: "tick", epoch, revision, generation, requestId: active.requestId, elapsed: "1" });
  h.stop();
  assert.equal(get(h.state).active, undefined);
  assert.equal(h.find(get(h.state).row, get(h.state)).list, "check");
  assert.equal(h.results.get(check).rows, rows, "rows are minted once, when the report is stored");
});

test("ac_web_04 the selected row survives reset, replay and eviction without diagnostic text", async () => {
  const h = page({ draft: async () => report([problem(1, "secret")]) });
  const { dispatch, log, counts } = h.state;
  h.state.dispatch({ kind: "explicit", operation: "Check" });
  await settle();
  const { selector } = h.results.get(get(h.state).check).rows[0];
  dispatch({ kind: "select_row", row: selector });
  assert.equal(get(h.state).row, selector);
  assert.deepEqual(replay(log), get(h.state));
  dispatch({ kind: "reset" });
  assert.equal(get(h.state).row, selector, "a dead selector is kept");
  assert.equal(h.find(selector, get(h.state)), undefined);
  for (let i = 0; i < 1000; i++) dispatch({ kind: "split", split: "48" });
  assert.equal(log.checkpoint.row, selector);
  assert.deepEqual(replay(log), get(h.state));
  assert.equal(log.version, "stage0/6");
  assert.throws(() => replay({ ...log, version: "stage0/5" }), /version/);
  assert.doesNotMatch(JSON.stringify(log), /secret/);
  const { refused } = counts;
  const bad = ["", "s", "s01", "1", "s18446744073709551616", "secret", 1, null];
  for (const row of bad) assert.equal(dispatch({ kind: "select_row", row }), false);
  assert.equal(dispatch({ kind: "select_row" }), false);
  assert.equal(dispatch({ kind: "select_row", row: "s9", message: "secret" }), false);
  assert.equal(counts.refused, refused + bad.length + 2);
  assert(dispatch({ kind: "select_row", row: "s18446744073709551615" }), "Stage 0 stores a well-formed selector it cannot judge");
  assert.equal(h.find(get(h.state).row, get(h.state)), undefined);
});

test("r_web_03 the selected row decides no other state", () => {
  const { dispatch, subscribe } = session();
  let state;
  subscribe(value => state = value);
  const event = (kind, fields = {}) => ({ kind, ...fields });
  const id = () => ({ epoch: state.epoch, revision: state.revision, generation: state.generation, requestId: state.active?.requestId });
  const edit = event("edit", { modified: true, undo: false });
  const finish = (status, published) => () => event("finish", { ...id(), status, report: id().requestId, problems: false, published });
  const steps = [event("open", { shared: true, hint: true }), edit,
    () => event("due", { epoch: state.epoch, revision: state.revision, generation: state.generation }), finish("Check finished", false),
    event("explicit", { operation: "Run" }), () => event("tick", { ...id(), elapsed: "1" }), finish("Check finished", false),
    finish("Run finished", false), event("explicit", { operation: "Build" }), () => event("disclosed", { ...id(), buildMs: "9000" }),
    () => event("approve_build", id()), finish("Build finished", true), event("revert_lock"),
    event("explicit", { operation: "Build", mode: "paste" }), event("cancel"), event("require_panel", { panel: "Lock" }),
    event("input", { modified: true }), event("reserve"), event("release"), event("invalidate"), event("gallery"), event("reset")];
  let checked = 0;
  for (const next of steps) {
    const value = typeof next === "function" ? next() : next;
    const [{ row: _, ...plain }, { row: kept, ...marked }] = ["", "s7"].map(row => reduce({ ...state, row }, value));
    assert.deepEqual(marked, plain, value.kind);
    assert.equal(kept, "s7", value.kind);
    assert(dispatch(value), value.kind);
    if (state.active) checked++;
  }
  assert(checked > 5, "the steps ran operations");
  const { row, ...rest } = reduce({ ...state, row: "s1" }, event("select_row", { row: "s2" }));
  const { row: before, ...same } = state;
  assert.deepEqual([row, before, rest], ["s2", "", same]);
});

test("r_web_06 F8 walks its list and wraps around", () => {
  const walk = (count, from, back) => {
    const seen = [];
    for (let i = 0; i <= count; i++) seen.push(from = step(count, from, back));
    return seen;
  };
  assert.deepEqual(walk(3, undefined, false), [0, 1, 2, 0]);
  assert.deepEqual(walk(3, undefined, true), [2, 1, 0, 2]);
  assert.deepEqual(walk(1, undefined, false), [0, 0]);
  assert.equal(step(3, 1, false), 2);
  assert.equal(step(3, 1, true), 0);
});

test("r_web_15 the status line starts with the host's words and stays short", () => {
  const place = { list: "run", index: 1, count: 5, selector: "s2" };
  assert.equal(announce(place, "Problem 9 of 9:\n\t two  lines "), "Problem 2 of 5: Problem 9 of 9: two lines");
  assert.equal(announce(place, "\u{1f600}".repeat(200)), "Problem 2 of 5: " + "\u{1f600}".repeat(200));
  assert.equal(announce(place, "\u{1f600}".repeat(201)), "Problem 2 of 5: " + "\u{1f600}".repeat(199) + "…");
});

test("r_web_15 the status line splits no visible character and no escape", () => {
  const place = { list: "run", index: 0, count: 1, selector: "s1" };
  const family = "\u{1f468}\u200d\u{1f469}\u200d\u{1f467}";
  const x = count => "x".repeat(count);
  for (const [message, shown] of [
    [x(194) + "\u202e", x(194) + "\\u202e"], [x(195) + "\u202e", x(195) + "…"], [x(194) + "\u202ey", x(194) + "…"],
    [x(198) + "e\u0301", x(198) + "e\u0301"], [x(199) + "e\u0301", x(199) + "…"], [x(197) + "e\u0301yy", x(197) + "e\u0301…"],
    [x(195) + family, x(195) + family], [x(196) + family, x(196) + "…"], ["a" + "\u0301".repeat(1000), "…"],
  ]) {
    assert.equal(announce(place, message), "Problem 1 of 1: " + shown);
    assert(Array.from(shown).length <= 200);
  }
});

test("r_web_07 build problems leave with their build", async () => {
  for (const leave of [h => h.edit(draft, true, false), h => h.state.dispatch({ kind: "reset" }),
    h => h.state.dispatch({ kind: "gallery" }), h => h.state.dispatch({ kind: "open", shared: false, hint: false })]) {
    const h = page();
    h.startBuild("tuple");
    await settle();
    assert.equal(get(h.buildFeedback).status, "Build refused");
    const [{ selector, problem: shown }] = get(h.buildFeedback).rows;
    assert.equal(shown.message, "stale");
    assert.equal(h.find(selector, get(h.state)).list, "build");
    leave(h);
    assert.equal(get(h.state).build, "");
    assert.equal(get(h.buildFeedback), undefined);
    assert.equal(h.find(selector, get(h.state)), undefined);
  }
});

// A page whose Check report is current, then one Build outcome. `published` is a result with a warning.
const published = { status: "ok", lock: "version = 1\n", artifacts: [], goals: [], diagnostics: [problem(4, "warned")] };
const refused = { status: "failed", lock: null, artifacts: [], goals: [], diagnostics: [problem(5, "unproved")] };
const fails = message => async () => { throw Error(message); };
const direct = approve => ({ beginBuild: async () => ({ disclosure: { build_ms: 1000 }, goals: [], requestText: "", requestBytes: 0,
  cached: false, approve, cancel() {} }) });
const pasted = submit => ({ beginPaste: async () => ({ prompt: { goal_index: 1, goal_total: 1, attempt: 0 }, submit, cancel() {} }) });

async function checked(h) {
  h.state.dispatch({ kind: "explicit", operation: "Check" });
  await settle();
  return h.results.get(get(h.state).check).rows[0].selector;
}
async function build(overrides) {
  const h = page({ draft: async () => report([problem(1)]), ...overrides });
  const check = await checked(h);
  if (overrides.beginPaste) h.startPaste();
  else h.startBuild("tuple");
  await settle();
  if (get(h.state).active?.phase === "pending_approval") h.approveBuild();
  if (get(h.state).active?.phase === "paste_awaiting") await h.submitPasteReply("{}");
  await settle();
  assert.equal(get(h.state).active, undefined, "the build ended");
  return { h, check };
}
const live = (h, selector) => h.find(selector, get(h.state));

test("r_web_07 every build outcome shows its own status and problems", async () => {
  for (const [name, overrides, status, message] of [
    ["direct published", direct(async () => published), "Build finished", "warned"],
    ["direct problems", direct(async () => refused), "Build · problems found", "unproved"],
    ["direct start throws", { beginBuild: fails("timeout") }, "Build stopped at the limit"],
    ["direct approval throws", direct(fails("Worker failed")), "Build failed"],
    ["paste refused", { beginPaste: async () => ({ refused }) }, "Build refused", "unproved"],
    ["paste already done", { beginPaste: async () => ({ done: published }) }, "Build finished", "warned"],
    ["paste start throws", { beginPaste: fails("Worker failed") }, "Build failed"],
    ["paste published", pasted(async () => ({ kind: "done", result: published })), "Build finished", "warned"],
    ["paste problems", pasted(async () => ({ kind: "done", result: refused })), "Build · problems found", "unproved"],
    ["paste reply throws", pasted(fails("timeout")), "Build stopped at the limit"],
  ]) {
    const { h, check } = await build(overrides);
    const feedback = get(h.buildFeedback);
    assert.equal(feedback?.status, status, name);
    assert.deepEqual(feedback.rows.map(row => row.problem.message), message ? [message] : [], name);
    for (const { selector } of feedback.rows) assert.equal(live(h, selector)?.list, "build", name);
    // Only a published build replaces the lock that the Check report was made with.
    assert.equal(live(h, check)?.list, status === "Build finished" ? undefined : "check", name);
  }
});

test("r_web_16 control and bidi characters are shown as escapes, and other text is unchanged", () => {
  // The ranges R-CLI-17 lists, each at both ends, beside the characters next to them.
  for (const code of [0x00, 0x1b, 0x7f, 0x9f, 0x061c, 0x200e, 0x200f, 0x202a, 0x202e, 0x2066, 0x2069]) {
    const shown = "a\\u" + code.toString(16).padStart(4, "0") + "b";
    assert.equal(safe("a" + String.fromCharCode(code) + "b"), shown);
  }
  for (const code of [0x09, 0x0a, 0x20, 0xa0, 0x061b, 0x061d, 0x200d, 0x2010, 0x2029, 0x202f, 0x2065, 0x206a]) {
    assert.equal(safe(String.fromCharCode(code)), String.fromCharCode(code));
  }
});

test("r_web_07 a lock revert retires Check and Build rows", async () => {
  const { h, check } = await build(direct(async () => published));
  assert.equal(live(h, check), undefined);
  const again = await checked(h);
  const [{ selector }] = get(h.buildFeedback).rows;
  assert.equal(live(h, again).list, "check");
  assert.equal(live(h, selector).list, "build");
  h.revertLock();
  assert.equal(live(h, again), undefined);
  assert.equal(live(h, selector), undefined);
  assert.equal(get(h.buildFeedback), undefined);
  assert.equal(live(h, await checked(h)).list, "check");
});
