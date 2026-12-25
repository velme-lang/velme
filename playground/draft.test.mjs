import assert from "node:assert/strict";
import test from "node:test";
import { get } from "svelte/store";
import { form } from "./form.ts";
import { assembling, begin, changed, comparedLater, exampleForm, confirm, diagnosticsOf, edit, reject, restart, runGoal, stateOf, unconfirmed, undo } from "./draft.ts";
import { host } from "./host.ts";

// Main calls Mid, which calls Leaf. Each goal has a check and an example, and Leaf two examples.
const goal = (id, name, after) => [
  { id, source: "goal " + name, warnings: [], marks: [], content: { kind: "goal", name, goal_kind: "leaf", plan: "plan-" + name,
    inputs: [{ name: "n", type: 0 }], result: 0, reaches: [], calls: after.map(goal => ({ goal })), after } },
  { id: id + ".check0", source: "", warnings: [], marks: [], content: { kind: "check", goal: id, condition: { kind: "result", type: 0 } } },
  { id: id + ".example0", source: "", warnings: [], marks: [], content: { kind: "example", goal: id, inputs: { n: 1 }, expected: 2 } },
];
const items = [
  ...goal("g2", "Leaf", []),
  { id: "g2.example1", source: "", warnings: [], marks: [], content: { kind: "example", goal: "g2", inputs: { n: 3 }, expected: 4 } },
  ...goal("g1", "Mid", ["g2"]), ...goal("g0", "Main", ["g1"]),
];
const header = "language: velme/0.4\n";
const read = { draft: { root: "g0", items, types: [{ t: "Number" }], declared: [] }, assembled: { source: header, diagnostics: [] } };
const from = { reply: 'a "reply"\n', sample: "x\n" };
const opened = () => begin(from, read);
const after = (draft, ...steps) => steps.reduce((held, [step, ...args]) => {
  const next = step(held, ...args);
  assert.equal(next.message, undefined, step.name + " " + args);
  return next;
}, draft);
const confirmed = draft => items.map(({ id }) => id).filter(id => stateOf(draft, id) === "confirmed");
const all = () => after(opened(), ...items.map(({ id }) => [confirm, id]));

test("ac_web_19 a new draft has everything waiting and nothing in the source", () => {
  const draft = opened();
  assert.ok(items.every(({ id }) => stateOf(draft, id) === "waiting"));
  assert.equal(draft.source, header);
  assert.deepEqual(JSON.parse(assembling(draft)), { assemble: { from, confirmed: [], edits: {} } });
});

test("ac_web_19 an item is confirmed after its goal, and a goal after the ones it calls", () => {
  const draft = opened();
  assert.deepEqual(confirm(draft, "g1"), { message: "Confirm Leaf first.", goals: ["Leaf"] });
  assert.deepEqual(confirm(draft, "g1.example0"), { message: "Confirm Mid first.", goals: ["Mid"] });
  assert.deepEqual(confirm(draft, "g2.check0").goals, ["Leaf"]);
  assert.match(confirm(draft, "g7").message, /no such part/);
  const next = after(draft, [confirm, "g2"], [confirm, "g1"], [confirm, "g1.check0"]);
  assert.deepEqual(confirmed(next), ["g2", "g1", "g1.check0"]);
  assert.deepEqual(confirmed(draft), [], "a step makes a new draft");
  // A rejected goal isn't a confirmed one.
  assert.deepEqual(confirm(after(draft, [reject, "g2"]), "g2.example0").goals, ["Leaf"]);
});

test("ac_web_19 the order of confirming changes nothing, and a repeated step is no step", () => {
  const one = after(opened(), [confirm, "g2"], [confirm, "g2.example1"], [confirm, "g2.example0"]);
  const other = after(opened(), [confirm, "g2"], [confirm, "g2.example0"], [confirm, "g2.example1"]);
  assert.equal(assembling(one), assembling(other));
  assert.equal(confirm(one, "g2"), one);
  const rejected = after(one, [reject, "g2.example0"]);
  assert.equal(reject(rejected, "g2.example0"), rejected);
  const waiting = after(rejected, [undo, "g2.example0"]);
  assert.equal(stateOf(waiting, "g2.example0"), "waiting");
  assert.equal(undo(waiting, "g2.example0"), waiting);
  // A rejected item can still be confirmed.
  assert.equal(stateOf(after(rejected, [confirm, "g2.example0"]), "g2.example0"), "confirmed");
});

test("ac_web_19 rejecting or undoing a goal puts back what rests on it, and only that", () => {
  const draft = after(all(), [reject, "g2.check0"], [reject, "g0.check0"], [edit, "g1.example0", { expected: "9" }]);
  for (const [step, state] of [[reject, "rejected"], [undo, "waiting"]]) {
    const leaf = after(draft, [step, "g2"]);
    assert.equal(stateOf(leaf, "g2"), state);
    assert.deepEqual(confirmed(leaf), []);
    // What was rejected stays rejected, and an edit is kept.
    assert.equal(stateOf(leaf, "g2.check0"), "rejected");
    assert.equal(stateOf(leaf, "g0.check0"), "rejected");
    assert.deepEqual(leaf.edits["g1.example0"], { inputs: {}, expected: "9" });
    assert.deepEqual(confirmed(after(draft, [step, "g1"])), ["g2", "g2.example0", "g2.example1"]);
    assert.deepEqual(confirmed(after(draft, [step, "g0"])),
      ["g2", "g2.example0", "g2.example1", "g1", "g1.check0", "g1.example0"]);
    // A check or an example carries nothing with it.
    assert.equal(confirmed(after(draft, [step, "g2.example0"])).length, confirmed(draft).length - 1);
  }
});

test("ac_web_19 an edit is source text, and is asked for only while its example is confirmed", () => {
  const long = "12345678901234567890.12345678";
  const waiting = after(opened(), [confirm, "g2"], [edit, "g2.example0", { inputs: { n: long }, expected: ' "a,\\"b" ' }]);
  assert.deepEqual(JSON.parse(assembling(waiting)).assemble.edits, {});
  const request = assembling(after(waiting, [confirm, "g2.example0"]));
  assert.ok(request.endsWith(`"edits":{"g2.example0":{"inputs":{"n":${long}},"expected": "a,\\"b" }}}}`), request);
  assert.equal(JSON.parse(request).assemble.edits["g2.example0"].expected, 'a,"b');
  assert.deepEqual(JSON.parse(assembling(after(waiting, [confirm, "g2.example0"], [edit, "g2.example0", { inputs: { n: "1" } }])))
    .assemble.edits, { "g2.example0": { inputs: { n: 1 } } }, "the last edit is the edit");
  assert.deepEqual(after(waiting, [edit, "g2.example0", {}]).edits, {});
  for (const id of ["g2", "g2.check0"]) assert.match(edit(waiting, id, { expected: "1" }).message, /Only an example/);
  assert.equal(edit(waiting, "g2.example0", { inputs: { m: "1" } }).input, "m");
  // Nothing but one whole JSON value gets in, so no text can close the object it is put in.
  for (const text of ["", "1,2", "1},\"expected\":{", "01", "NaN", 1, null]) {
    assert.equal(edit(waiting, "g2.example0", { expected: text }).input, null, String(text));
    assert.equal(edit(waiting, "g2.example0", { inputs: { n: text } }).input, "n", String(text));
  }
});

// Review of P14c: the Worker's reader refuses these, which failed the whole request.
test("ac_web_19 a value the Worker can't read is refused beside its input", () => {
  const deep = depth => "[".repeat(depth) + "]".repeat(depth);
  const number = '"$serde_json::private::Number"';
  for (const text of ['"\\ud800"', '"\ud800"', '{"\\uDC00":1}', '["a",{"b":"\\ud83d"}]', '{"a":"\\ud800","a":1}', deep(121), `{"a":${deep(121)},"a":1}`,
    `{${number}:"x"}`, `{"a":[{${number} : "5"}]}`, '{"\\u0024serde_json::private::RawValue":"5"}']) {
    JSON.parse(text);
    const refusal = { message: "This isn't a JSON value." };
    assert.deepEqual(edit(opened(), "g2.example0", { expected: text }), { ...refusal, input: null }, text);
    assert.deepEqual(edit(opened(), "g2.example0", { inputs: { n: text } }), { ...refusal, input: "n" }, text);
  }
  for (const text of ['"\\ud83d\\ude00"', '"\u{1F600}"', '"\\\\ud800"', '{"a":"[{\\"[["}', deep(120), "[" + Array(200).fill("[]") + "]", "1e400",
    "-0.0", number, '{"__proto__":1}', '"' + "x".repeat(200_000) + '"']) {
    assert.equal(edit(opened(), "g2.example0", { expected: text }).message, undefined, text.slice(0, 60));
  }
});

// Review of P14c: the root goal's name went out in links and Checks before it was confirmed.
test("ac_web_19 the project runs the root goal only while it is confirmed", () => {
  assert.equal(runGoal(opened()), "Main");
  const named = { ...opened(), items: items.map(item => item.id === "g0" ? { ...item, content: { ...item.content, name: "Root" } } : item) };
  assert.equal(runGoal(named), "Main");
  const whole = after(named, ...items.map(({ id }) => [confirm, id]));
  assert.equal(runGoal(whole), "Root");
  for (const draft of [after(whole, [reject, "g0"]), after(whole, [undo, "g0"]), after(whole, [undo, "g2"]), restart(whole)]) {
    assert.equal(runGoal(draft), "Main");
  }
});

test("ac_web_19 a clash of two examples shows on both, a failed check on the example", () => {
  const found = (item, related) => ({ code: "VL0506", severity: "error", message: "", item, related: related.map(item => ({ item, message: "" })) });
  const clash = found("g2.example1", ["g2.example0"]), check = found("g1.example0", ["g1.check0"]), loose = found(null, []);
  const draft = { ...all(), diagnostics: [clash, check, loose] };
  assert.deepEqual(diagnosticsOf(draft, "g2.example0"), [clash]);
  assert.deepEqual(diagnosticsOf(draft, "g2.example1"), [clash]);
  assert.deepEqual(diagnosticsOf(draft, "g1.example0"), [check]);
  assert.deepEqual(diagnosticsOf(draft, "g1.check0"), []);
  assert.deepEqual(diagnosticsOf(draft, "g2"), []);
});

test("ac_web_19 a goal with calls says that its examples are compared later", () => {
  const draft = opened();
  assert.deepEqual(["g2", "g2.example0", "g1", "g1.example0", "g0.check0"].map(id => comparedLater(draft, id)),
    [false, false, true, true, true]);
});

test("ac_web_19 a drafted goal can't be built before it and an example of it are confirmed", () => {
  const source = "goal Leaf(n: Number) -> Number:\ngoal Mid(n: Number) -> Number:\n";
  const draft = after(opened(), [confirm, "g2"], [confirm, "g1"], [confirm, "g1.check0"]);
  assert.deepEqual(unconfirmed(draft, source), ["an example of Leaf", "an example of Mid"]);
  assert.deepEqual(unconfirmed(after(draft, [confirm, "g2.example1"]), source), ["an example of Mid"]);
  // A goal the user took out by hand is in no build.
  assert.deepEqual(unconfirmed(draft, "goal Middle(n: Number) -> Number:\n"), []);
  // Review of P14c: a goal that came back into the source without the user's word was let through.
  assert.deepEqual(unconfirmed(opened(), source), ["Leaf", "Mid"]);
  assert.deepEqual(unconfirmed(after(draft, [reject, "g1"]), source), ["an example of Leaf", "Mid"]);
});

test("ac_web_19 a reset draft waits whole and keeps its edits", () => {
  const draft = restart({ ...after(all(), [edit, "g2.example0", { expected: "7" }]), source: "x" });
  assert.deepEqual(confirmed(draft), []);
  assert.equal(draft.source, header);
  assert.equal(draft.edits["g2.example0"].expected, "7");
});

// The host over a controller that assembles by listing what it was asked for.
globalThis.window ??= { setTimeout, clearTimeout, setInterval, clearInterval };
const settle = async () => { for (let i = 0; i < 20; i++) await new Promise(resolve => setImmediate(resolve)); };
function page(overrides = {}) {
  const asked = [], written = [], built = [];
  const answer = request => {
    const { assemble } = JSON.parse(request);
    if (!assemble) return JSON.stringify({ read });
    const named = assemble.confirmed.filter(id => !id.includes(".")).map(id => items.find(item => item.id === id).content.name);
    const source = header + named.map(name => `goal ${name}(n: Number) -> Number:\n`).join("") + "# " + assemble.confirmed.join(" ") +
      JSON.stringify(assemble.edits) + "\n";
    return JSON.stringify({ assembled: { source: assemble.confirmed.length ? source : header, diagnostics: [] } });
  };
  const controller = {
    onReplacement() {}, onKeyChange() {}, cancel() {}, load() {}, unload() {}, ready: async () => {}, grant: () => ({ grant: true }),
    draft: async () => JSON.stringify({ status: "ok", results: [], diagnostics: [] }),
    ask: async request => { asked.push(request); return answer(request); },
    beginPaste: async () => { built.push("paste"); throw Error("no assistant"); },
    beginBuild: async () => { built.push("build"); throw Error("no provider"); },
    ...overrides,
  };
  let project;
  const h = host(controller, "r", next => { project = next; }, undefined, (source, goal) => {
    written.push(source);
    project = { ...project, goal };
    type(source);
  });
  function type(source) {
    project = { ...project, source };
    h.edit(project, true, false);
  }
  const open = draft => {
    project = { id: "draft.velme", source: draft?.source ?? "typed", lock: "", artifacts: [], goal: "Main", input: "{}" };
    h.install(project, undefined, draft);
    h.state.dispatch({ kind: "open", shared: false, hint: false });
  };
  return { h, asked, written, built, answer, type, open, draft: () => get(h.drafts.draft), source: () => project.source, goal: () => project.goal,
    project: () => project };
}
const started = async overrides => {
  const p = page(overrides);
  const { status, draft } = await p.h.drafts.read(from);
  assert.equal(status, "done");
  assert.equal(p.draft(), undefined, "reading opens nothing");
  p.open(draft);
  p.asked.length = 0;
  return p;
};

test("ac_web_19 a step is written once it was assembled, through the edit path", async () => {
  const p = await started();
  const before = get(p.h.state).revision;
  assert.deepEqual(await p.h.drafts.confirm("g2"), { status: "done" });
  assert.deepEqual(p.written, [p.draft().source]);
  assert.match(p.source(), /goal Leaf/);
  assert.equal(get(p.h.state).revision, String(BigInt(before) + 1n));
  assert.equal(get(p.h.state).modified, true);
  // The same step again, and steps that leave the source as it is, ask and write nothing.
  assert.deepEqual(await p.h.drafts.confirm("g2"), { status: "done" });
  assert.deepEqual(await p.h.drafts.reject("g0"), { status: "done" });
  assert.deepEqual(await p.h.drafts.edit("g2.example0", { expected: "5" }), { status: "done" });
  assert.equal(p.asked.length, 1);
  assert.equal(p.written.length, 1);
  assert.equal((await p.h.drafts.confirm("g0")).message, "Confirm Mid first.");
  await p.h.drafts.confirm("g2.example0");
  assert.match(p.source(), /"expected":5/);
  await p.h.drafts.undo("g2");
  assert.equal(p.source(), header);
});

test("ac_web_19 a refused, stopped or failed step leaves the draft and the source", async () => {
  for (const [ask, status] of [
    [async () => '{"errors":[{"error":"value","item":"g2","input":null,"problem":{"message":"not a number"}}]}', "refused"],
    [async () => '{"errors":[]}', "failed"],
    [async () => "{", "failed"],
    [async () => { throw Error("timeout"); }, "limit"],
    [async () => { throw Error("browser_resource_limit"); }, "limit"],
    [async () => { throw Error("cancelled"); }, "cancelled"],
    [async () => { throw Error("Worker failed"); }, "failed"],
  ]) {
    let broken = false;
    const p = await started({ ask: request => broken ? ask() : Promise.resolve(JSON.stringify({ read })) });
    broken = true;
    const [draft, source] = [p.draft(), p.source()];
    const outcome = await p.h.drafts.confirm("g2");
    assert.equal(outcome.status, status);
    assert.ok(outcome.message);
    assert.equal(p.draft(), draft);
    assert.equal(p.source(), source);
    assert.equal(get(p.h.drafts.started), undefined);
    // The slot is free again.
    assert.equal(get(p.h.state).admitting, 0);
  }
});

test("ac_web_19 a hand edit is never overwritten, and putting the text back lifts that", async () => {
  const p = await started();
  await p.h.drafts.confirm("g2");
  await p.h.drafts.confirm("g2.example0");
  const text = p.source();
  p.type(text + "# mine\n");
  for (const step of [() => p.h.drafts.confirm("g2.example1"), () => p.h.drafts.undo("g2"), () => p.h.drafts.reject("g2.example0"),
    () => p.h.drafts.edit("g2.example0", { expected: "3" })]) {
    const outcome = await step();
    assert.deepEqual([outcome.status, outcome.message], ["refused", "You changed the program yourself. Undo your change to go on with the draft."]);
  }
  assert.equal(p.source(), text + "# mine\n");
  assert.equal(p.asked.length, 2);
  // What wouldn't rewrite the source is still free.
  assert.equal((await p.h.drafts.reject("g0")).status, "done");
  p.type(text);
  assert.equal((await p.h.drafts.confirm("g2.example1")).status, "done");
});

test("ac_web_19 one step at a time, and an answer for something older is dropped", async () => {
  let give;
  const p = await started({ ask: request => {
    if (!JSON.parse(request).assemble) return Promise.resolve(JSON.stringify({ read }));
    return new Promise(resolve => { give = () => resolve(p.answer(request)); });
  } });
  let step = p.h.drafts.confirm("g2");
  await settle();
  assert.ok(get(p.h.drafts.started) > 0);
  assert.equal((await p.h.drafts.confirm("g2")).status, "busy");
  assert.equal((await p.h.drafts.reject("g0")).status, "busy");
  give();
  assert.equal((await step).status, "done");
  const kept = () => [p.draft(), p.source()];
  // Typing while a step runs, a reset, and another project.
  const text = p.source();
  for (const [change, status] of [
    [() => p.type(text + "# mine\n"), "refused"],
    [() => p.h.state.dispatch({ kind: "reset" }), "stale"],
    [() => p.open(undefined), "stale"],
  ]) {
    p.type(text);
    step = p.h.drafts.confirm("g2.example0");
    await settle();
    change();
    const before = kept();
    give();
    assert.equal((await step).status, status);
    assert.deepEqual(kept(), before);
  }
  assert.equal(p.draft(), undefined, "another project drops the draft");
  assert.equal((await p.h.drafts.confirm("g2")).status, "stale");
});

test("ac_web_19 a stopped step ends at once, waiting or running, and the next one goes on", async () => {
  let cancels = 0, asks = 0, checks = 0, held = true;
  let fail;
  const pending = () => new Promise((_, reject) => { fail = reject; });
  const p = await started({
    cancel() { cancels++; fail?.(Error("cancelled")); },
    ask(request) {
      if (!JSON.parse(request).assemble) return Promise.resolve(JSON.stringify({ read }));
      asks++;
      return held ? pending() : Promise.resolve(p.answer(request));
    },
    draft: () => checks++ ? Promise.resolve('{"status":"ok","results":[],"diagnostics":[]}') : pending(),
  });
  const running = p.h.drafts.confirm("g2");
  await settle();
  p.h.drafts.stop();
  assert.equal((await running).status, "cancelled");
  assert.equal(cancels, 1);
  held = false;
  // A Check that runs has the slot. Stopping the step that waits for it leaves the Check alone.
  p.h.state.dispatch({ kind: "explicit", operation: "Check" });
  const waiting = p.h.drafts.confirm("g2");
  await settle();
  p.h.drafts.stop();
  assert.equal((await waiting).status, "cancelled");
  assert.equal(cancels, 1);
  assert.equal(get(p.h.state).active.kind, "Check");
  const next = p.h.drafts.confirm("g2");
  await settle();
  assert.equal(asks, 1, "the next step waits for the Check too");
  p.h.stop();
  assert.equal((await next).status, "done");
  assert.equal(asks, 2, "the stopped one never asked");
});

test("ac_web_19 a build is refused by name before any prompt until each goal has a confirmed example", async () => {
  for (const [kind, press] of [["paste", h => h.startPaste()], ["build", h => h.startBuild("tuple")]]) {
    const p = await started();
    await p.h.drafts.confirm("g2");
    await p.h.drafts.confirm("g1");
    await p.h.drafts.confirm("g2.example0");
    press(p.h);
    await settle();
    assert.deepEqual(p.built, [], kind);
    assert.equal(get(p.h.buildFeedback).status, "Confirm an example of Mid first.");
    assert.equal(get(p.h.state).active, undefined, "the slot is free");
    assert.equal(get(p.h.pastePrompt), undefined);
    assert.equal(get(p.h.disclosure), undefined);
    await p.h.drafts.confirm("g1.example0");
    press(p.h);
    await settle();
    assert.deepEqual(p.built, [kind]);
    // Taking the example back brings the refusal back.
    await p.h.drafts.undo("g1.example0");
    press(p.h);
    await settle();
    assert.deepEqual(p.built, [kind]);
    // Review of P14c: neither does a rejected goal build whose text is back in the source.
    const text = p.source();
    await p.h.drafts.confirm("g1.example0");
    await p.h.drafts.reject("g1");
    p.type(text);
    press(p.h);
    await settle();
    assert.deepEqual(p.built, [kind]);
    assert.equal(get(p.h.buildFeedback).status, "Confirm Mid first.");
  }
});

test("ac_web_19 a step that writes the source names the goal to run", async () => {
  const p = await started({ ask: async request => JSON.parse(request).assemble ? p.answer(request) : JSON.stringify({ read: {
    ...read, draft: { ...read.draft, items: items.map(item => item.id === "g0" ? { ...item, content: { ...item.content, name: "Root" } } : item) } } }) });
  for (const id of ["g2", "g1"]) await p.h.drafts.confirm(id);
  assert.equal(p.goal(), "Main");
  await p.h.drafts.confirm("g0");
  assert.equal(p.goal(), "Root");
  await p.h.drafts.reject("g0");
  assert.equal(p.goal(), "Main");
});

test("ac_web_19 a step waits for no build and ends none", async () => {
  const p = await started({ beginPaste: () => new Promise(() => {}) });
  await p.h.drafts.confirm("g2");
  await p.h.drafts.confirm("g2.example0");
  p.h.startPaste();
  await settle();
  assert.equal((await p.h.drafts.confirm("g1")).message, "Finish or cancel the build first.");
  assert.equal(get(p.h.state).active.kind, "Build");
});

test("ac_web_19 a refused reply comes back with its retry text", async () => {
  const refused = { refusals: [{ rule: "no-program", line: 1, column: 1 }], retry: "Velme refused the program." };
  const p = page({ ask: async () => JSON.stringify({ refused }) });
  assert.deepEqual(await p.h.drafts.read({ reply: "no" }), { status: "refused", ...refused });
});

test("ac_web_19 no Stage 0 event or state holds a draft", async () => {
  const p = await started();
  await p.h.drafts.confirm("g2");
  await settle();
  const log = JSON.stringify([p.h.state.log, get(p.h.state)]);
  assert.ok(p.h.state.log.events.length > 2);
  for (const text of ["plan-", "Leaf", "g2", "reply"]) assert.ok(!log.includes(text), text);
});

test("ac_web_19 a reset puts the draft back and its undo brings it again", async () => {
  const p = await started();
  await p.h.drafts.confirm("g2");
  const held = p.draft();
  p.h.resetDraft(false);
  p.type(header);
  assert.deepEqual(confirmed(p.draft()), []);
  p.h.resetDraft(true);
  p.type(held.source);
  assert.equal(p.draft(), held);
  assert.equal((await p.h.drafts.confirm("g1")).status, "done");
});

// Review of P14c: the undo stayed and dropped what the user did to the draft since the reset.
test("ac_web_19 a step that changes only the draft ends the reset's undo", async () => {
  for (const step of [h => h.drafts.edit("g2.example0", { expected: "5" }), h => h.drafts.reject("g0")]) {
    const p = await started();
    await p.h.drafts.confirm("g2");
    p.h.resetDraft(false);
    p.h.edit({ ...p.project(), source: header }, true, true);
    assert.equal(get(p.h.state).undo, true);
    // A refused step and one that changes nothing leave it.
    assert.equal((await p.h.drafts.confirm("g1")).status, "refused");
    assert.equal((await p.h.drafts.undo("g0")).status, "done");
    assert.equal(get(p.h.state).undo, true);
    const { revision } = get(p.h.state);
    assert.equal((await step(p.h)).status, "done");
    assert.equal(get(p.h.state).undo, false);
    assert.equal(get(p.h.state).revision, revision, "the source is the same");
    const kept = p.draft();
    p.h.resetDraft(true);
    assert.equal(p.draft(), kept);
  }
});

// A goal over every kind of type a form has a control for.
const typed = () => {
  const types = [{ t: "Number" }, { t: "Text" }, { t: "Record", name: "Order" }, { t: "List", of: 2 }, { t: "Optional", of: 1 },
    { t: "Domain", name: "Size" }, { t: "Domain", name: "Positive" }];
  const positive = { kind: "binary", type: 0, op: "gt", left: { kind: "value", type: 0 }, right: { kind: "number", type: 0, text: "0" } };
  const declared = [{ name: "Order", source: "", shape: { kind: "record", fields: [{ name: "total", type: 6 }, { name: "note", type: 4 }] } },
    { name: "Size", source: "", shape: { kind: "one_of", members: ["S", "L"] } },
    { name: "Positive", source: "", shape: { kind: "where", base: 0, where: positive } }];
  const content = { kind: "goal", name: "G", after: [], calls: [], reaches: [], result: 0,
    inputs: [{ name: "answer", type: 3 }, { name: "size", type: 5 }] };
  const example = { kind: "example", goal: "g0",
    inputs: { answer: [{ total: JSON.rawJSON("12345678901234567890.5"), note: null }], size: "S" }, expected: 1 };
  return begin(from, { draft: { root: "g0", types, declared, items: [
    { id: "g0", source: "", warnings: [], marks: [], content },
    { id: "g0.example0", source: "", warnings: [], marks: [], content: example }] }, assembled: { source: header, diagnostics: [] } });
};

test("ac_web_20 an example's values go into the form's signature and come out with every digit", () => {
  const draft = typed();
  const made = exampleForm(draft, "g0.example0");
  assert.equal(made.answer, "answer_", "a name no input has");
  assert.equal(made.inputs, '{"answer": [{"total":12345678901234567890.5,"note":null}], "size": "S"}');
  assert.equal(made.expected, '{"answer_": 1}');
  assert.deepEqual(made.signature.goals.map(([name, params]) => [name, params]), [
    ["inputs", [["answer", ["list", ["ref", "Order"]]], ["size", ["ref", "Size"]]]], ["answer", [["answer_", "Number"]]]]);
  assert.deepEqual(made.signature.types.map(([name, kind]) => [name, kind]), [["Order", "record"], ["Size", "oneOf"], ["Positive", "where"]]);
  const fields = form(made.inputs, made.signature, "inputs").fields;
  assert.deepEqual(fields.map(field => [field.name, field.kind]), [["answer", "list"], ["size", "choice"]]);
  assert.equal(fields[0].children[0].children[0].value, "12345678901234567890.5");

  assert.deepEqual(changed(draft, "g0.example0", made.inputs, made.expected), {}, "nothing changed is no edit");
  const next = made.inputs.replace('"S"', '"L"');
  assert.deepEqual(changed(draft, "g0.example0", next, '{"answer_": 2.50}'), { inputs: { size: '"L"' }, expected: "2.50" });
  assert.deepEqual(changed(draft, "g0.example0", '{"size": "S"}', made.expected),
    { message: "Give a value for answer.", box: "inputs", input: "answer" });
  assert.deepEqual(changed(draft, "g0.example0", made.inputs, "{}"),
    { message: "Give a value for answer_.", box: "expected", input: "answer_" });

  const held = after(draft, [edit, "g0.example0", { inputs: { size: '"L"' } }]);
  assert.ok(exampleForm(held, "g0.example0").inputs.includes('"size": "L"'));
  assert.ok(exampleForm(held, "g0.example0", true).inputs.includes('"size": "S"'), "the drafted values are still there");
});

test("ac_web_20 a type this doesn't know gives no form", () => {
  const draft = typed();
  draft.types[0].t = "Money";
  assert.equal(exampleForm(draft, "g0.example0"), undefined);
});

test("ac_web_20 a change keeps nothing back: a text that isn't the goal's values is refused", () => {
  const draft = typed();
  const made = exampleForm(draft, "g0.example0");
  for (const [text, message] of [
    ['{"answer": [], "size": "S"', "This isn't valid JSON."],
    ["[1]", "This isn't a JSON object."],
    ['{"answer": [], "size": "S", "siez": "L"}', "The goal has no value `siez`."],
    ['{"answer": [], "size": "S", "size": "L"}', "`size` appears twice in one object."],
  ]) {
    assert.deepEqual(changed(draft, "g0.example0", text, made.expected), { message, box: "inputs" }, text);
    assert.deepEqual(changed(draft, "g0.example0", made.inputs, text), { message: message === "The goal has no value `siez`."
      ? "The goal has no value `answer`." : message, box: "expected" }, "expected " + text);
  }
});
