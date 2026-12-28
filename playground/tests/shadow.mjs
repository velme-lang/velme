import { createHash } from "node:crypto";
import { stripTypeScriptTypes } from "node:module";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { initial, replay, reduce, reduceSettings, rowSelector, session as stageZero, tabs } from "../state.ts";
import { initial as bytes } from "../shell.ts";
import { settingsAdapter } from "../adapter.ts";
import { frame, sections, yieldOnce } from "../stage1.ts";
import { harness, theme, font, size, turn, record } from "./shell-harness.mjs";

const start = JSON.parse(bytes);
function textSize(settings) {
  return { ...settings, size: String(settings.size) };
}

function apply(settings, change) {
  const event = { ...settings, kind: "settings", [change.kind.slice(4)]: change.value };
  return textSize(reduceSettings(settings, event));
}

// Load a private copy so negative controls change the product without editing the checkout.
async function mutantAdapter(field) {
  const source = file => readFileSync(new URL("../" + file, import.meta.url), "utf8");
  const module = text => "data:text/javascript;base64," + Buffer.from(stripTypeScriptTypes(text)).toString("base64");
  const withState = file => source(file).replace("./state.ts", new URL("../state.ts", import.meta.url).href);
  const adapterFor = shell => withState("adapter.ts")
    .replace("./shell.ts", module(shell))
    .replace("../packages/svelte/index.ts", new URL("../../packages/svelte/index.ts", import.meta.url).href);
  const shell = withState("shell.ts")
    .replace("./stage1.ts", new URL("../stage1.ts", import.meta.url).href)
    .replace("./intent-policy.ts", new URL("../intent-policy.ts", import.meta.url).href);
  if (field === "fallback font") {
    const adapter = adapterFor(shell);
    const dropped = adapter.replace("notice(fallback);", 'if (change.kind === "set_font") return; notice(fallback);');
    assert.notEqual(dropped, adapter);
    return (await import(module(dropped))).settingsAdapter;
  }
  const altered = field === "missing refusal" ? shell.replace("this.#record(this.#outcome(logged",
    'if (code !== "refused_commit") this.#record(this.#outcome(logged') :
    field === "field" ? shell.replace("bytes === JSON.stringify(expected)", "true").replace("...expected,", "...JSON.parse(bytes),") :
    field === "intent" ? shell.replace("commitIntents(settingsPolicy, intents,", 'commitIntents(settingsPolicy, "[]",') :
    field === "twice" ? shell.replace("step.entry.settle(\"committed\");",
    'step.entry.settle("committed"); this.#publish?.(bytes, id);') :
    shell.replace("if (!header?.startsWith", `const expectedIds = JSON.parse(step.fence + "}");
      expectedIds.${field} = JSON.parse(header).${field};
      step.fence = JSON.stringify(expectedIds).slice(0, -1);
      if (!header?.startsWith`);
  assert.notEqual(altered, shell);
  return (await import(module(adapterFor(altered)))).settingsAdapter;
}

// P10f finding 1: count inside the real reducer, including calls whose result is discarded.
async function countedState(early = false) {
  const source = readFileSync(new URL("../state.ts", import.meta.url), "utf8")
    .replace("./provider.ts", import.meta.resolve("../provider.ts"))
    .replace("svelte/store", import.meta.resolve("svelte/store"));
  const instrumented = stripTypeScriptTypes(source)
    .replace(/function reduceSettings\([^)]*\)\s*\{/, "$& reductions++;");
  assert(instrumented.includes("reductions++;"));
  const code = early ? instrumented.replace(/function dispatch\([^)]*\)\s*\{/,
    '$& if (input.size === "016") reduceSettings(state.settings, input);') : instrumented;
  if (early) assert.notEqual(code, instrumented);
  return import("data:text/javascript;base64," + Buffer.from("export let reductions = 0;\n" + code).toString("base64"));
}

async function session(goal, run, mutant, state, domain) {
  const program = goal.program;
  const create = state?.session ?? stageZero;
  const host = create(), comparison = create();
  let live, observed;
  host.subscribe(state => { live = textSize(state.settings); });
  comparison.subscribe(state => { observed = textSize(state.settings); });
  assert.deepEqual(live, start);
  let oracle = start, failures = 0, sequence = 0, generation = 0, epoch = 0, instance = 0;
  const publications = [], dispatches = [], terminals = [], scheduled = [], queue = [];
  let cleanup, reenter, active, previous, running, pending;
  const adapter = mutant ? await mutantAdapter(mutant) : settingsAdapter;
  const h = harness({ after(fn) { cleanup = fn; } }, true, record, undefined, release =>
    adapter(release, {
      subscribe: comparison.subscribe,
      recordShell: comparison.recordShell,
      dispatch(event, entry) {
        dispatches.push(event);
        return comparison.dispatch(event, entry);
      }
    }, () => {}), program.release, goal.identity ?? { shellTable: program.digest, glueSource: "g", workerSource: "source" });
  const { lane, latest, timers } = h;
  lane.status.subscribe(status => { pending = status.pending; });
  lane.subscribe(value => {
    publications.push(value);
    reenter?.();
  });
  assert.deepEqual(publications.splice(0), [start]);
  const log = comparison.log;
  const caps = new Set();
  const evidence = createHash("sha256");
  const observe = data => evidence.update(JSON.stringify(data) + "\n");
  let resetPending = false;
  let arrival = 0;
  // Independently measure the candidate log before eviction, including the old checkpoint.
  const retained = { version: log.version, checkpoint: structuredClone(log.checkpoint), events: [] };
  function boundary(entry, last) {
    assert.equal(entry.arrival, String(++arrival), "dispatcher order");
    retained.events.push(entry);
    const bytes = value => Buffer.byteLength(JSON.stringify(value));
    assert(log.events.length <= 1000 && bytes(log) <= 262144, "replay limit");
    while (retained.events.length > 1000 || bytes(retained) > 262144) {
      caps.add(retained.events.length > 1000 ? "events" : "bytes");
      const old = retained.events.shift();
      const checkpoint = retained.checkpoint;
      if (old.event) {
        assert.equal(old.event.kind, "reset");
        checkpoint.required = "Code";
        checkpoint.requirement = String(Number(checkpoint.requirement) + 1);
        checkpoint.epoch = String(Number(checkpoint.epoch) + 1);
      } else {
        const { outcome, projection } = old.shell;
        if (projection) checkpoint.settings = { ...projection, size: Number(projection.size) };
        const counted = ["worker", "timeout", "refused_step", "refused_commit"].includes(outcome);
        const failures = outcome === "committed" ? 0 : (checkpoint.recoveries?.settings.failures ?? 0) + Number(counted);
        checkpoint.recoveries = { settings: { failures, disabled: failures >= 3, program } };
      }
    }
    if (!last) return;
    assert.equal(log.events.length, retained.events.length, "eviction boundary");
    assert.equal(log.events[0], retained.events[0]);
    assert.deepEqual(log.checkpoint, retained.checkpoint);
  }
  async function ready() {
    await turn();
    const worker = latest();
    assert.deepEqual(worker.messages.map(m => m.op), ["init"]);
    assert.equal(worker.messages.shift().instance, String(++instance));
    const hello = await goal.start?.(String(instance));
    running = worker;
    if (hello) worker.onmessage({ data: hello });
    else worker.handshake({ shellTable: program.digest });
    for (const initial of [bytes, '{"split":55}', '{"selected":"Check"}', '{"row":""}']) {
      const warmup = worker.messages.shift();
      assert.equal(warmup?.op, "step", "missing warm-up");
      const [header, state] = sections(warmup.frame);
      assert.equal(JSON.parse(header).event, "0");
      assert.equal(state, initial);
      if (goal.step) {
        await goal.post?.(warmup.frame, true);
        const reply = await goal.step(warmup.frame, true);
        worker.onmessage({ data: { op: "step", reply } });
      } else worker.reply();
    }
    assert(lane.diagnostics.ready);
  }
  function submit(change, refused = false) {
    if (refused) {
      assert.equal(host.dispatch({ kind: "settings", ...live, [change.kind.slice(4)]: change.value }),
        false, "Stage 0 malformed admission");
    }
    const ticket = lane.submit(change);
    observe([change.kind, change.value, ticket.sequence]);
    const admitted = !refused && failures < 3 && queue.length < 9;
    assert.equal(ticket.sequence, admitted ? String(++sequence) : null, "admission sequence");
    const item = { ...ticket, change };
    if (admitted) queue.push(item);
    ticket.result.then(outcome => terminals.push([item, outcome]));
    return item;
  }
  function settle(ticket, outcome, code = outcome) {
    scheduled.push([ticket, outcome, code]);
    if (ticket.sequence) queue.splice(queue.indexOf(ticket), 1);
    if (ticket === active) active = undefined;
    if (outcome === "committed") {
      failures = 0;
      oracle = apply(oracle, ticket.change);
      generation++;
    }
    if (outcome === "failed" || code === "refused_step" || code === "refused_commit") failures++;
  }
  const publishes = code => code === "committed" || code === "fallback";
  async function check() {
    await turn();
    if (running?.dead) {
      assert.deepEqual(running.messages, []);
      running = undefined;
      await goal.stop?.();
    }
    const status = lane.diagnostics;
    assert.equal(pending, queue.length, "admission count");
    assert.deepEqual(terminals, scheduled.filter(([, outcome]) => outcome !== "fallback").map(([ticket, outcome]) => [ticket, outcome]), "terminal outcome");
    const published = scheduled.some(([, , code]) => publishes(code));
    assert.deepEqual(dispatches.splice(0), published ? [{ kind: "settings", ...oracle }] : [], "host dispatch");
    assert.deepEqual(publications.splice(0), published ? [oracle] : [], "subscriber publication");
    const added = scheduled.length + Number(resetPending);
    const entries = added ? log.events.slice(-added) : [];
    if (resetPending) {
      const reset = entries.shift();
      assert.equal(reset.event.kind, "reset");
      observe(reset.event.kind);
      boundary(reset, !entries.length);
      resetPending = false;
    }
    for (const [ticket, , code] of scheduled) {
      const entry = entries.shift();
      const shell = { record: "settings", sequence: ticket.sequence, program, outcome: code };
      if (publishes(code)) shell.projection = oracle;
      assert.deepEqual(entry?.shell, shell, "product replay entry");
      observe([entry.shell.sequence, entry.shell.outcome, entry.shell.projection]);
      boundary(entry, !entries.length);
    }
    assert.equal(log.events.length, retained.events.length);
    terminals.length = scheduled.length = 0;
    assert.deepEqual(observed, oracle, "subscribed comparison state");
    assert.deepEqual(JSON.parse(status.bytes), oracle, "full record");
    assert.equal(status.failures, failures);
    assert.equal(status.disabled, failures >= 3);
    assert.equal(status.generation, String(generation));
    const { recoveries, ...state } = replay(log);
    assert.deepEqual(state, { ...initial, epoch: String(epoch), required: epoch ? "Code" : undefined, requirement: String(epoch),
      settings: { ...oracle, size: Number(oracle.size) } }, "dispatcher replay");
    if (log.events.length) assert.deepEqual(recoveries, { settings: { failures, disabled: failures >= 3, program } });
    if (running && !active && queue.length) {
      active = queue[0];
      const message = running.messages.shift();
      assert.equal(message?.op, "step", "missing frame");
      const [header, prior, input] = sections(message.frame);
      assert.deepEqual(JSON.parse(header), { release: program.release, instance: String(instance),
        epoch: String(epoch), revision: "0", event: active.sequence, generation: String(generation),
        demo: "settings", kind: active.change.kind }, "outbound identity");
      assert.deepEqual(JSON.parse(prior), oracle);
      assert.deepEqual(JSON.parse(input), { value: active.change.value });
      active.frame = message.frame;
      await goal.post?.(message.frame);
    }
    if (running) assert.deepEqual(running.messages, [], "extra outbound frame");
  }
  async function commit(ticket, nested) {
    await check();
    assert.equal(active, ticket);
    if (domain) {
      const [header, prior, payload] = sections(ticket.frame);
      domain.push([prior, JSON.parse(header).kind, payload]);
    }
    const response = await goal.step(ticket.frame);
    const [meta, next, intents] = sections(response);
    assert.equal(JSON.parse(meta).status, "ok");
    const deliver = reply => latest().onmessage({ data: { op: "step", reply } });
    if (previous) {
      deliver(previous);
      await check();
    }
    for (const field of ["release", "instance", "epoch", "record", "generation", "event"]) {
      const ids = JSON.parse(meta);
      const wrong = field === "release" ? (ids.release[0] === "a" ? "b" : "a") + ids.release.slice(1)
        : field === "record" ? "another" : String(BigInt(ids[field]) + 1n);
      const stale = frame([JSON.stringify({ ...ids, [field]: wrong }), next, intents]);
      deliver(stale);
      await check();
    }
    previous = response;
    let candidate = response;
    if (mutant === "field") candidate = frame([meta, JSON.stringify({ ...JSON.parse(next), size: "24" }), intents]);
    if (mutant === "intent") candidate = frame([meta, next, '["persist"]']);
    const [, proposed, ordered] = sections(candidate);
    let queued;
    reenter = nested && (() => { queued = submit(nested); });
    deliver(candidate);
    reenter = undefined;
    settle(ticket, "committed");
    await check();
    assert.deepEqual(JSON.parse(ordered), [], "ordered intents");
    assert.deepEqual(JSON.parse(proposed), oracle, "candidate projection");
    deliver(candidate);
    await check();
    return queued;
  }
  async function step(change, outcome = "committed") {
    const edit = { [change.kind.slice(4)]: change.value };
    const expected = { ...live, ...edit };
    assert(host.dispatch({ kind: "settings", ...expected }));
    assert.deepEqual(live, expected, "live subscription");
    const ticket = submit(change);
    if (failures >= 3) {
      settle(ticket, "disabled");
      await check();
      lane.change(change);
      scheduled.push([ticket, "fallback", "fallback"]);
      oracle = apply(oracle, change);
      generation++;
    } else {
      if (!lane.diagnostics.ready) await ready();
      await check();
      if (outcome === "committed") return commit(ticket);
      if (outcome === "timeout") {
        timers.at(-1).fn();
        await yieldOnce();
      } else if (outcome === "worker") latest().onerror();
      else if (outcome === "refused_commit") latest().reply({}, '["persist"]');
      else latest().reply({}, "[]", {}, "refused");
      settle(ticket, outcome.startsWith("refused_") ? "refused" : "failed", outcome);
    }
    await check();
  }
  function reset() {
    assert(host.dispatch({ kind: "reset" }));
    epoch++;
    assert(comparison.dispatch({ kind: "reset" }));
    resetPending = true;
    lane.reset();
  }
  try {
    await ready();
    await check();
    await run({ reset, latest, submit, settle, check, ready, commit, step,
      actual: { log, caps, replay: () => replay(log).recoveries?.settings }, live: () => live });
    assert.equal(queue.length, 0);
    return evidence.digest("hex");
  } finally {
    cleanup();
    if (running) {
      assert(running.dead);
      await goal.stop?.();
    }
  }
}
async function ordering({ step, reset, latest, submit, settle, check, ready, commit }) {
  await step(font, "refused_step");
  const first = submit(theme);
  await check();
  const queue = [];
  for (let i = 0; i < 8; i++) {
    queue.push(submit(i % 2 ? size : font));
    await check();
  }
  settle(submit(theme), "overflow");
  await check();
  queue[1].cancel();
  settle(queue.splice(1, 1)[0], "cancelled");
  await check();
  const retired = latest();
  first.cancel();
  settle(first, "cancelled");
  await check();
  await ready();
  retired.reply();
  await check();
  reset();
  for (const ticket of queue.splice(0)) settle(ticket, "superseded");
  await check();
  queue.push(submit(font), submit(size));
  await ready();
  const nested = await commit(queue.shift(), theme);
  for (const ticket of queue) await commit(ticket);
  await commit(nested);
  const active = submit(size);
  await check();
  const waiting = submit(font);
  await check();
  const old = latest();
  reset();
  settle(active, "superseded");
  settle(waiting, "superseded");
  await check();
  old.reply();
  await check();
  const restart = submit(theme);
  await ready();
  await commit(restart);
}

function eviction(cap) {
  return async ({ step, submit, settle, check, actual, live, reset }) => {
    await step(theme, "timeout");
    assert.equal(live().theme, "dark");
    await step(size, "worker");
    async function fill(until) {
      for (let i = 0; i < 1005 && !until(); i++) {
        if (actual.replay().disabled) {
          await step({ kind: "set_font", value: i % 2 ? "Courier" : "Menlo" });
          continue;
        }
        settle(submit({ kind: "set_size", value: "016" }, true), "refused");
        await check();
      }
      assert(until());
    }
    await fill(() => actual.log.checkpoint.recoveries?.settings.failures === 2);
    assert.deepEqual([...actual.caps], [cap]);
    // Forbidden intent must log a commit refusal and survive checkpoint eviction.
    await step(font, "refused_commit");
    reset();
    await check();
    await step(size);
    await fill(() => actual.log.checkpoint.settings.size === 24);
    assert(actual.log.checkpoint.recoveries.settings.disabled);
  };
}

export function generated(seed) {
  const events = [];
  for (let i = 0; i < 32; i++) {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    const binding = record.events[seed % 3];
    const payload = binding.payloads[(seed >>> 8) % binding.payloads.length];
    events.push([binding.kind.slice(4), JSON.parse(payload).value,
      i % 9 === 2 ? "timeout" : i % 9 === 3 ? "worker" : "committed"]);
  }
  return events;
}

export async function settingsDomain(goal, domain = [], early = false) {
  const state = await countedState(early);
  return session(goal, async ({ step, live, submit, check, settle, reset, latest }) => {
    const worker = latest();
    const post = worker.postMessage.bind(worker);
    let steps = 0;
    worker.postMessage = data => {
      if (data.op === "step") steps++;
      post(data);
    };
    for (const [field, value] of [["theme", "Dark"], ["font", ""], ["size", "016"],
      ["size", "15"], ["size", "25"], ["size", 16], ["size", null]]) {
      const before = state.reductions;
      settle(submit({ kind: "set_" + field, value }, true), "refused");
      await turn();
      assert.equal(state.reductions - before, 0, "reduction before refusal");
      assert.equal(steps, 0, "Worker step before refusal");
      await check();
      assert.deepEqual(live(), start);
    }
    const baseline = state.reductions;
    for (const theme of ["light", "system", "dark"]) {
      await step({ kind: "set_theme", value: theme });
      for (const font of ["Menlo", "monospace", "Courier"]) {
        await step({ kind: "set_font", value: font });
        for (const size of ["16", "18", "20", "24"]) {
          await step({ kind: "set_size", value: size });
          assert.deepEqual(live(), { theme, font, size });
        }
      }
    }
    assert(state.reductions > baseline);
    assert.equal(steps, 48);
    const active = submit({ kind: "set_size", value: "16" });
    await check();
    const queued = submit({ kind: "set_theme", value: "system" });
    await check();
    reset();
    settle(active, "superseded");
    settle(queued, "superseded");
    await check();
    assert.deepEqual(live(), { theme: "dark", font: "Courier", size: "24" });
  }, undefined, state, domain);
}

export async function settingsParity(goal, entries, domain) {
  // P10f finding 2: match every committed request from the lane, including its prior record.
  assert.equal(domain.length, 48);
  assert.deepEqual(entries.slice(1000).map(e => [e.state, e.kind, e.payload]), domain, "native domain transitions");
  const digest = createHash("sha256");
  let compared = 0;
  const seen = new Set();
  let prior = bytes;
  const fence = { release: goal.program.release, instance: "1", epoch: "0", revision: "0" };
  await goal.start(fence.instance);
  try {
    const warmup = { ...fence, event: "0", generation: "0" };
    const request = frame([JSON.stringify({ ...warmup, demo: "settings", kind: "set_theme" }), bytes, '{"value":"system"}']);
    await goal.post(request, true);
    assert.deepEqual(await goal.step(request, true), frame([
      JSON.stringify({ ...warmup, record: "settings", status: "ok" }), bytes, "[]"
    ]), "settings parity warm-up");
    for (const [i, entry] of entries.entries()) {
      const { demo, kind, state, payload, next_state, intents } = entry;
      assert.equal(demo, "settings");
      if (i === 1000) prior = bytes;
      assert.equal(state, prior);
      assert.equal(intents, "[]");
      const next = apply(JSON.parse(state), { kind, value: JSON.parse(payload).value });
      assert.deepEqual(JSON.parse(next_state), next, "native projection");
      const ids = { ...fence, event: String(i + 1), generation: String(i) };
      await goal.post(frame([JSON.stringify({ ...ids, demo, kind }), state, payload]));
      assert.deepEqual(await goal.step(), frame([
        JSON.stringify({ ...ids, record: demo, status: "ok" }), next_state, intents
      ]), "native Worker bytes at " + i);
      digest.update(JSON.stringify([state, kind, payload, next_state, intents]) + "\n");
      compared++;
      seen.add(next_state);
      prior = next_state;
    }
    assert.equal(seen.size, 36);
    assert.equal(compared, 1048);
    return { name: "settings-parity", compared, digest: digest.digest("hex") };
  } finally { await goal.stop(); }
}

export async function shadow(goal, corpus = JSON.parse(readFileSync(new URL("./shadow.json", import.meta.url)))) {
  const cases = new Map(Object.entries(corpus.sessions));
  assert.deepEqual([...cases.keys()], ["appearance", "recovery"]);
  for (const seed of [17, 239]) cases.set(String(seed), generated(seed));
  const evidence = [];
  for (const [name, events] of cases) {
    const before = goal.calls;
    assert.equal(events.length, ["appearance", "recovery"].includes(name) ? 4 : 32, "incomplete schedule");
    if (name === "appearance") assert.deepEqual(events, [
      ["theme", "dark", "committed"], ["font", "Courier", "committed"],
      ["size", "20", "committed"], ["theme", "dark", "committed"]]);
    if (name === "recovery") assert.deepEqual(events, [
      ["size", "24", "timeout"], ["theme", "light", "worker"],
      ["font", "Menlo", "committed"], ["theme", "system", "committed"]]);
    const digest = await session(goal, async ({ step }) => {
      for (const [field, value, outcome] of events) await step({ kind: "set_" + field, value }, outcome);
    });
    const commits = events.filter(([, , outcome = "committed"]) => outcome === "committed").length;
    assert(commits > 0 && goal.calls - before === commits, "missing current goal evidence");
    evidence.push(name);
    goal.completed?.(name, digest);
  }
  assert.deepEqual(evidence, ["appearance", "recovery", "17", "239"]);
  const order = await session(goal, ordering);
  goal.completed?.("ordering", order);
  for (const cap of ["events", "bytes"]) {
    // Short fixture identity exercises the count limit independently of release hash lengths.
    const digest = await session({ program: cap === "events" ? { release: "r", digest: "t" } :
      { release: "a".repeat(128), digest: "b".repeat(128) } }, eviction(cap));
    goal.completed?.(cap, digest);
  }
}

export async function missingFallbackFont(goal) {
  await assert.rejects(session(goal, async ({ step }) => {
    for (let i = 0; i < 3; i++) await step(theme, "refused_commit");
    await step(font);
  }, "fallback font"), /host dispatch/);
}

export async function missingCommitRefusal(goal) {
  await assert.rejects(session(goal, ({ step }) => step(theme, "refused_commit"), "missing refusal"),
    /product replay entry/);
}

export async function mutants(goal) {
  for (const [mutation, error] of [["field", /host dispatch/], ["intent", /ordered intents/],
    ["twice", /subscriber publication/]]) {
    await assert.rejects(session(goal, ({ step }) => step(theme), mutation), error);
  }
  for (const field of ["release", "instance", "epoch", "record", "generation", "event"]) {
    await assert.rejects(session(goal, ({ step }) => step(theme), field), /admission count/);
  }
  await assert.rejects(session({ ...goal, step(request, warmup) {
    if (warmup) return goal.step(request, true);
    throw Error("unexpected timeout");
  } },
    ({ step }) => step(theme)), /unexpected timeout/);
}

// Compare native and Worker results with the TypeScript successor of every [state, payload, next] transition.
async function recordParity(goal, entries, record, event, transitions) {
  assert.equal(entries.length, transitions.length);
  const digest = createHash("sha256");
  const fence = { release: goal.program.release, instance: "1", epoch: "0", revision: "0" };
  await goal.start(fence.instance);
  try {
    for (const [i, entry] of entries.entries()) {
      const { demo, kind, state, payload, next_state, intents } = entry;
      const [before, change, after] = transitions[i].map(value => JSON.stringify(value));
      assert.deepEqual([demo, kind, state, payload, intents], [record, event, before, change, "[]"]);
      assert.equal(next_state, after, "TypeScript successor at " + i);
      const ids = { ...fence, event: String(i + 1), generation: String(i) };
      await goal.post(frame([JSON.stringify({ ...ids, demo, kind }), state, payload]));
      assert.deepEqual(await goal.step(), frame([
        JSON.stringify({ ...ids, record: demo, status: "ok" }), next_state, intents
      ]), record + " Worker bytes at " + i);
      digest.update(JSON.stringify([state, kind, payload, next_state, intents]) + "\n");
    }
    return { name: record + "-parity", compared: entries.length, digest: digest.digest("hex") };
  } finally { await goal.stop(); }
}

export function layoutParity(goal, entries) {
  return recordParity(goal, entries, "layout", "set_split", [30, 55, 70].flatMap(split =>
    Array.from({ length: 101 }, (_, value) => [{ split }, { value },
      { split: reduce({ ...initial, split }, { kind: "split", split: String(value) }).split }])));
}

export function panelParity(goal, entries) {
  return recordParity(goal, entries, "panel", "set_panel", tabs.flatMap(selected => tabs.map(value => [{ selected }, { value },
    { selected: reduce({ ...initial, selected }, { kind: "select", panel: value, requirement: "0" }).selected }])));
}

// The selectors have no catalog to try in full, so the native sequence holds the boundaries and seeded ones, and then
// everything both sides must refuse.
export async function selectionParity(goal, entries) {
  const corpus = JSON.parse(readFileSync(new URL("./selectors.json", import.meta.url)));
  const values = entries.map(entry => JSON.parse(entry.payload).value);
  const accepted = 64;
  assert.deepEqual(values.slice(0, corpus.accept.length), corpus.accept);
  assert.deepEqual(values.slice(accepted, -1), corpus.reject);
  assert.equal(values.at(-1), "s" + "1".repeat(16371));
  assert(values.every((value, i) => rowSelector(value) === i < accepted), "TypeScript admission");
  let row = "";
  const evidence = await recordParity(goal, entries.slice(0, accepted), "selection", "select_row", values.slice(0, accepted).map(value => {
    const before = { row };
    ({ row } = reduce({ ...initial, row }, { kind: "select_row", row: value }));
    return [before, { value }, { row }];
  }));
  const ids = event => ({ release: goal.program.release, instance: "1", epoch: "0", revision: "0", event, generation: "0" });
  const step = async (event, value) => {
    const request = frame([JSON.stringify({ ...ids(event), demo: "selection", kind: "select_row" }), '{"row":""}', JSON.stringify({ value })]);
    await goal.post(request, event === "0");
    return goal.step(request, event === "0");
  };
  const reply = (event, rest) => JSON.stringify({ ...ids(event), record: "selection", ...rest });
  await goal.start("1");
  try {
    assert.deepEqual(await step("0", ""), frame([reply("0", { status: "ok" }), '{"row":""}', "[]"]), "the empty value warms up");
    for (const [i, entry] of entries.slice(accepted).entries()) {
      assert.deepEqual([entry.status, entry.code], ["refused", "malformed_protocol"]);
      const event = String(i + 1);
      assert.deepEqual(await step(event, values[accepted + i]),
        frame([reply(event, { status: "refused", code: entry.code })]), "Worker refusal of " + JSON.stringify(values[accepted + i]).slice(0, 40));
    }
  } finally { await goal.stop(); }
  return { ...evidence, refused: entries.length - accepted };
}
