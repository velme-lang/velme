import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { registerHooks } from "node:module";
import { join, win32 } from "node:path";
import test from "node:test";
import { build } from "vite";
import { sources } from "./sources.mjs";
import { ShellLane } from "./shell.ts";
import { commitIntents, settingsPolicy } from "./intent-policy.ts";
import { applied, local, prepare, settingsPolicy as panel, trusted } from "./tests/intent-panel.mjs";
import { harness, record, theme, turn } from "./tests/shell-harness.mjs";

// Swap just the policy import for one lane. Shipping code has no policy selector.
async function panelLane() {
  const hook = registerHooks({
    resolve(specifier, context, next) {
      if (specifier === "./intent-policy.ts" && context.parentURL?.endsWith("/shell.ts?panel")) {
        return next("./tests/intent-panel.mjs", context);
      }
      return next(specifier, context);
    },
  });
  try { return (await import("./shell.ts?panel")).ShellLane; }
  finally { hook.deregister(); }
}

const focus = target => ({ kind: "focus", target });
const scroll = target => ({ kind: "scroll", target });

function* fuzz(seed) {
  let state = seed;
  function pick(items) {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    return items[Math.floor(state / 2 ** 32 * items.length)];
  }
  const valid = () => pick([focus, scroll])(pick(local));
  const prefix = length => Array.from({ length }, valid);
  for (let round = 0; round < 8; round++) {
    for (let n = 0; n <= 3; n++) {
      const list = prefix(n);
      yield { bytes: JSON.stringify(list), expected: list };
      if (n < 3) yield { bytes: JSON.stringify([...list, { kind: pick(["click", "style", "FOCUS"]), target: pick(local) }]) };
    }
    yield { bytes: JSON.stringify(prefix(pick([4, 5, 9]))) };
    for (const target of ["foreign", "stale", "replaced", "fixture.title.child", ...Object.keys(trusted)]) {
      yield { bytes: JSON.stringify([...prefix(2), pick([focus, scroll])(target)]) };
    }
    const bytes = JSON.stringify(prefix(2));
    yield { bytes: pick([bytes.slice(0, -1), " " + bytes, bytes + "null", "\uFEFF" + bytes]) };
  }
}

function* corpus() {
  const ordered = [focus(local[0]), scroll(local[1]), focus(local[0])];
  yield { bytes: JSON.stringify(ordered), expected: ordered };
  yield { bytes: JSON.stringify(ordered), failedCommit: true };
  for (const bytes of ["", "[ ]", "null", "{}", "[null]", "[42]", '[{"kind":"focus"}]',
    '[{"kind":"focus","target":["fixture.title"]}]', '[{"target":"fixture.title","kind":"focus"}]',
    '[{"kind":"focus","target":"fixture.title","extra":true}]', '[{"kind":"focus","kind":"focus","target":"fixture.title"}]',
    '[{"kind":"focus","target":"fixture.\\u0074itle"}]']) yield { bytes };
  for (const seed of [17, 328, 0x10f00d]) yield* fuzz(seed);
}

async function exercise(t, Lane, cases) {
  const commits = [], publications = [], outcomes = [];
  let accept = true;
  const { lane, latest } = harness(t, true, record, undefined, release => new Lane(release,
    bytes => { commits.push(bytes); return accept; }, () => {}, bytes => publications.push(bytes),
    entry => outcomes.push(entry.outcome)));
  await turn();
  latest().ready();
  for (const [i, { bytes, expected, failedCommit = false }] of cases.entries()) {
    // A successful empty step clears the failure streak and leaves a noninitial previous record.
    const baseline = lane.submit(theme);
    latest().reply();
    assert.equal(await baseline.result, "committed");
    const before = lane.status;
    const controls = { ...trusted };
    const value = JSON.parse(before.bytes).font === "Menlo" ? "Courier" : "Menlo";
    const next = JSON.stringify({ ...JSON.parse(before.bytes), font: value });
    const label = `${Lane === ShellLane ? "settings" : "panel"} #${i} ${bytes}`;
    commits.length = publications.length = outcomes.length = 0;
    prepare();
    const valid = Lane === ShellLane ? bytes === "[]" : !!expected || failedCommit;
    const allowed = valid && !failedCommit;
    accept = !failedCommit;
    const request = lane.submit({ kind: "set_font", value });
    const replay = latest().reply({}, bytes);
    replay();
    accept = true;
    assert.deepEqual(commits, valid ? [next] : [], label);
    assert.deepEqual(publications, allowed ? [next] : [], label);
    assert.deepEqual(applied, allowed ? expected : [], label);
    assert.deepEqual(trusted, controls, label);
    assert.equal(lane.status.bytes, allowed ? next : before.bytes, label);
    assert.equal(lane.status.generation, String(Number(before.generation) + Number(allowed)), label);
    assert.equal(lane.status.failures, allowed ? 0 : 1, label);
    assert.equal(lane.status.code, allowed ? "" : "refused_commit", label);
    assert.deepEqual(outcomes, allowed ? [] : ["refused_commit"], label);
    assert.equal(await request.result, allowed ? "committed" : "refused", label);
  }
}

test("ac_web_10 ordered intents and atomic refusal under panel and Settings policies", async t => {
  const cases = [...corpus()];
  assert.equal(cases.length, 422);
  t.diagnostic(`${cases.length} cases per policy`);
  await exercise(t, await panelLane(), cases);
  await exercise(t, ShellLane, cases);
});

test("p10g closed kinds and empty Settings policy", async t => {
  assert.deepEqual({ ...settingsPolicy, targets: settingsPolicy.targets.size },
    { panel: "settings", kinds: [], max: 0, targets: 0 });
  for (const change of [{ kinds: ["focus"] }, { targets: [local[0]] }, { max_per_step: 1 }]) {
    const { lane, instances } = harness(t, true, { ...record, intents: { ...record.intents, ...change } });
    await turn();
    assert.equal(lane.status.code, "startup");
    assert.equal(instances.length, 0);
  }
  prepare();
  for (const [kinds, kind] of [[["focus"], "scroll"], [["focus", "click"], "click"]]) {
    const bytes = JSON.stringify([{ kind, target: local[0] }]);
    const calls = [];
    assert.equal(commitIntents({ ...panel, kinds }, bytes, () => { calls.push("commit"); return true; },
      () => calls.push("publish")), false);
    assert.deepEqual(calls, []);
    assert.deepEqual(applied, []);
  }
});

const fixture = /intent-panel|intent-policy\.test|fixture\.(panel|title|body|end)/;
function checkProductSources(readDir, read = readFileSync, joinPath = join) {
  for (const file of sources(".", readDir, joinPath)) {
    assert.doesNotMatch(read(file, "utf8"), fixture, file);
  }
}

test("p10g product sources and release bundle exclude the test panel", async () => {
  assert.ok(sources().includes(join("..", "packages", "svelte", "index.ts")));
  checkProductSources();
  const { output } = await build({ logLevel: "silent", build: { write: false } });
  const chunks = output.filter(item => item.type === "chunk");
  const ids = chunks.flatMap(chunk => Object.keys(chunk.modules));
  assert.ok(ids.some(id => id.endsWith("/intent-policy.ts")));
  assert.ok(ids.some(id => id.endsWith("/packages/svelte/index.ts")));
  for (const id of ids) assert.doesNotMatch(id, /\/(playground|packages\/svelte)\/tests\/|\.test\.mjs/);
  for (const chunk of chunks) assert.doesNotMatch(chunk.code, fixture);
});

function nestedImport(joinPath) {
  const file = joinPath("panels", "preview.ts");
  const files = { [file]: 'if (import.meta.env.DEV) import("../tests/intent-panel.mjs");' };
  function readDir(dir, options) {
    const name = dir === "." ? "panels" : "preview.ts";
    return options?.withFileTypes ? [{ name, isDirectory: () => dir === "." }] : [name];
  }
  assert.throws(() => checkProductSources(readDir, path => files[path], joinPath),
    { code: "ERR_ASSERTION", message: file, operator: "doesNotMatch" });
}

test("p10g review 3 nested development imports cannot reach the test panel", () => {
  nestedImport(join);
});

test("p10g re-review 3: detect nested development imports with Windows separators", () => {
  nestedImport(win32.join);
});

// Exercise callbacks inside the real lane with another submission already waiting.
async function callbackBatch(t, configure, refused = false, onPublish) {
  prepare();
  const Lane = await panelLane();
  const commits = [], publications = [], errors = [];
  const previous = globalThis.reportError;
  globalThis.reportError = error => errors.push(error.message);
  t.after(() => {
    if (previous) globalThis.reportError = previous;
    else delete globalThis.reportError;
  });
  const onCommit = configure(panel.targets);
  const { lane, latest } = harness(t, true, record, undefined, release => new Lane(release,
    bytes => { commits.push(bytes); if (commits.length === 1) onCommit?.(); return true; },
    () => {}, bytes => { publications.push(bytes); onPublish?.(); }));
  await turn();
  latest().ready();
  const before = lane.status.bytes;
  const first = lane.submit(theme);
  const following = lane.submit({ kind: "set_font", value: "Menlo" });
  latest().reply({}, JSON.stringify([focus(local[0]), scroll(local[1]), focus(local[2])]));
  assert.equal(await first.result, refused ? "refused" : "committed");
  assert.equal(commits.length, refused ? 0 : 1);
  assert.deepEqual(publications, commits);
  assert.equal(lane.status.bytes, refused ? before : commits[0]);
  if (refused) {
    assert.equal(lane.status.code, "refused_commit");
    assert.deepEqual(applied, []);
  }
  latest().reply();
  assert.equal(await following.result, "committed");
  assert.equal(commits.length, refused ? 1 : 2);
  assert.deepEqual(publications, commits);
  return errors;
}

test("p10g re-review 1: last ownership lookup replaces an earlier binding", async t => {
  let reads = 0;
  await callbackBatch(t, targets => {
    targets.onLookup = name => {
      if (name === local[2] && ++reads === 2) targets.set(local[1], targets.get(local[1]));
    };
  }, true);
  assert.equal(reads, 2);
});

test("p10g re-review 2: focus revokes body ownership through the registry", async t => {
  let bypass, duringFocus;
  const errors = await callbackBatch(t, targets => {
    const title = targets.get(local[0]), body = targets.get(local[1]);
    targets.set(local[0], { ...title, apply(kind) {
      title.apply(kind);
      bypass = Reflect.set(body, "owner", "another.panel");
      targets.set(local[1], { ...body, owner: "another.panel" });
      duringFocus = targets.owner(local[1]);
    } });
  });
  assert.deepEqual(applied, [focus(local[0]), scroll(local[1]), focus(local[2])]);
  assert.equal(bypass, false);
  assert.equal(duringFocus, panel.panel);
  assert.deepEqual(errors, []);
  assert.equal(panel.targets.owner(local[1]), "another.panel");
});

for (const when of ["commit", "focus"]) {
  test(`p10g review 1 defer ownership changes during ${when}`, async t => {
    const observed = [];
    const errors = await callbackBatch(t, targets => {
      const title = targets.get(local[0]), body = targets.get(local[1]);
      const replace = () => targets.set(local[1], { ...body, owner: "another.panel" });
      if (when === "commit") return replace;
      targets.set(local[0], { ...title, apply(kind) { title.apply(kind); replace(); } });
    }, false, () => observed.push(panel.targets.owner(local[1])));
    assert.deepEqual(errors, []);
    assert.deepEqual(observed, [panel.panel, "another.panel"]);
    assert.deepEqual(applied, [focus(local[0]), scroll(local[1]), focus(local[2])]);
    assert.equal(panel.targets.owner(local[1]), "another.panel");
  });
}

for (const method of ["owner", "prepare"]) {
  test(`p10g review 2 throwing ${method} refuses before commit and drains`, async t => {
    await callbackBatch(t, targets => {
      const fail = () => { throw Error(method); };
      if (method === "owner") targets.onLookup = fail;
      else targets.set(local[1], { ...targets.get(local[1]), prepare: fail });
    }, true);
  });
}

test("p10g review 2 throwing apply settles the commit and drains", async t => {
  let attempts = 0;
  const errors = await callbackBatch(t, targets => {
    targets.set(local[1], { ...targets.get(local[1]), apply() { attempts++; throw Error("scroll failed"); } });
  });
  assert.equal(attempts, 1);
  assert.deepEqual(errors, ["scroll failed"]);
  assert.deepEqual(applied, [focus(local[0]), focus(local[2])]);
});

test("p10g review 2 no fallible ownership callbacks after acceptance", async t => {
  const errors = await callbackBatch(t, targets => {
    return () => { targets.onLookup = () => { throw Error("lookup failed"); }; };
  });
  assert.deepEqual(errors, []);
  assert.deepEqual(applied, [focus(local[0]), scroll(local[1]), focus(local[2])]);
});
