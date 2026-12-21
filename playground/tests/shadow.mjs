import { createHash } from "node:crypto";
import { stripTypeScriptTypes } from "node:module";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { initial, replay, reduceSettings, session as stageZero } from "../state.ts";
import { initial as bytes } from "../shell.ts";
import { settingsAdapter } from "../adapter.ts";
import { frame, sections, yieldOnce } from "../stage1.ts";
import { harness, theme, font, size, turn, record } from "./shell-harness.mjs";

const start = JSON.parse(bytes);
function apply(settings, change) {
  const event = { ...settings, kind: "settings", [change.kind.slice(4)]: change.value };
  const next = reduceSettings(settings, event);
  return { ...next, size: String(next.size) };
}

function settings(state) {
  return { ...state.settings, size: String(state.settings.size) };
}

// Load a private copy so negative controls change the product without editing the checkout.
async function mutantAdapter(field) {
  const source = file => readFileSync(new URL("../" + file, import.meta.url), "utf8");
  const module = text => "data:text/javascript;base64," + Buffer.from(stripTypeScriptTypes(text)).toString("base64");
  const shell = source("shell.ts").replace("./stage1.ts", new URL("../stage1.ts", import.meta.url).href);
  const altered = field === "missing refusal" ? shell.replace("this.#record?.(this.#outcome(code ?? outcome",
    'if (code !== "refused_commit") this.#record?.(this.#outcome(code ?? outcome') :
    field === "field" ? shell.replace("bytes === JSON.stringify(expected)", "true").replace("projection: expected", "projection: JSON.parse(bytes)") :
    field === "intent" ? shell.replace('intents === "[]"', "true") :
    field === "twice" ? shell.replace("step.entry.settle(\"committed\");",
    'step.entry.settle("committed"); this.#publish?.(bytes);') :
    shell.replace("if (!header?.startsWith", `const expectedIds = JSON.parse(step.fence + "}");
      expectedIds.${field} = JSON.parse(header).${field};
      step.fence = JSON.stringify(expectedIds).slice(0, -1);
      if (!header?.startsWith`);
  assert.notEqual(altered, shell);
  const adapter = source("adapter.ts").replace("./state.ts", new URL("../state.ts", import.meta.url).href)
    .replace("./shell.ts", module(altered));
  return (await import(module(adapter))).settingsAdapter;
}

async function session(goal, run, mutant) {
  const program = goal.program;
  const host = stageZero(), comparison = stageZero();
  let live, observed;
  host.subscribe(state => { live = settings(state); });
  comparison.subscribe(state => { observed = settings(state); });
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
        checkpoint.epoch = String(Number(checkpoint.epoch) + 1);
      } else {
        const { outcome, projection } = old.shell;
        if (projection) checkpoint.settings = { ...projection, size: Number(projection.size) };
        const counted = ["worker", "timeout", "refused_step", "refused_commit"].includes(outcome);
        const failures = outcome === "committed" ? 0 : (checkpoint.recovery?.failures ?? 0) + Number(counted);
        checkpoint.recovery = { failures, disabled: failures >= 3, program };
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
    else worker.ready({ shellTable: program.digest });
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
    if (outcome === "committed" || code === "fallback") {
      oracle = apply(oracle, ticket.change);
      generation++;
    }
    if (outcome === "committed") failures = 0;
    if (outcome === "failed" || code === "refused_step" || code === "refused_commit") failures++;
  }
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
    const commit = scheduled.some(([, , code]) => code === "committed");
    const published = commit || scheduled.some(([, , code]) => code === "fallback");
    assert.deepEqual(dispatches.splice(0), commit ? [{ kind: "settings", ...oracle }] : [], "host dispatch");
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
    for (const [ticket, outcome, code] of scheduled) {
      const entry = entries.shift();
      const shell = { record: "settings", sequence: ticket.sequence, program, outcome: code };
      if (["committed", "fallback"].includes(code)) shell.projection = oracle;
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
    const reconstructed = replay(log);
    const { recovery, ...state } = reconstructed;
    assert.deepEqual(state, { ...initial, epoch: String(epoch), settings: { ...oracle, size: Number(oracle.size) } }, "dispatcher replay");
    if (log.events.length) assert.deepEqual(recovery, { failures, disabled: failures >= 3, program });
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
      assert(comparison.dispatch({ kind: "settings", ...observed, ...edit }));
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
  try {
    await ready();
    await check();
    await run({ reset() { epoch++; assert(comparison.dispatch({ kind: "reset" })); resetPending = true; lane.reset(); }, latest, submit, settle, check, ready, commit, step,
      actual: { log, caps, replay: () => replay(log).recovery }, live: () => live });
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
    await fill(() => actual.log.checkpoint.recovery?.failures === 2);
    assert.deepEqual([...actual.caps], [cap]);
    // Forbidden intent must log a commit refusal and survive checkpoint eviction.
    await step(font, "refused_commit");
    reset();
    await check();
    await step(size);
    await fill(() => actual.log.checkpoint.settings.size === 24);
    assert(actual.log.checkpoint.recovery.disabled);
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
  await assert.rejects(session({ ...goal, step() { throw Error("unexpected timeout"); } },
    ({ step }) => step(theme)), /unexpected timeout/);
}
