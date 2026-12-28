import assert from "node:assert/strict";
import test from "node:test";
import { setImmediate as turn } from "node:timers/promises";
import { createAdapter } from "@velme/svelte";
import {
  c_526567697374726174696f6e as registration, encode_t_526567697374726174696f6e as encode,
} from "../../../examples/workshop/generated/bindings.mjs";
import { emptyDraft, FIELD_LIMITS } from "./draft.ts";
import { createAnswers, createFormPort, createInitialRegistration } from "./form-port.ts";

const start = createInitialRegistration();
const draft = createAnswers({ ...emptyDraft(), name: "Ada", attendance: "online" }).value;
const team = registration({ page: "team", answers: draft, problem: "" }).value;
const advance = { kind: "advance", draft };
const back = { kind: "back", draft };
const reset = { kind: "start_over" };
const success = value => ({ ok: true, value, bytes: encode(value).value });
const deadline = { ok: false, failure: { kind: "limit", reason: "deadline" } };

function fixture() {
  const loads = [], calls = [], commits = [], retired = [];
  const port = createFormPort(options => {
    const load = Promise.withResolvers();
    const goal = kind => (input, options) => {
      const call = Promise.withResolvers();
      calls.push({ kind, input, options, ...call });
      return call.promise;
    };
    const program = {
      goals: {
        g_416476616e6365: goal("advance"), g_4261636b: goal("back"), g_53746172744f766572: goal("start_over"),
      },
      dispose() { retired.push(program); },
    };
    loads.push({ options, program, ready: () => load.resolve({ ok: true, value: program }), ...load });
    return load.promise;
  }, start);
  const adapter = createAdapter(port, assert.fail);
  adapter.subscribe(state => commits.push(state));
  return { loads, calls, commits, retired, port, ...adapter };
}

async function running() {
  const f = fixture();
  const warm = f.port.warmup();
  await turn();
  f.loads[0].ready();
  assert.equal((await warm).ok, true);
  return f;
}

test("ac_emb_19 pending steps ignored and commits ordered", async () => {
  const f = await running();
  const first = f.submit(advance);
  assert.equal(f.calls.length, 0);
  for (const duplicate of [advance, back]) {
    assert.deepEqual(await f.submit(duplicate).result, { kind: "ignored" });
  }
  assert.equal(f.calls.length, 1);
  assert.deepEqual(f.loads[0].options.limits, { load_ms: 30_000 });
  assert.deepEqual(f.calls[0].options.limits, { max_fuel: 200_000, max_run_fuel: 200_000, run_ms: 2_000 });
  f.calls[0].resolve(success(team));
  assert.equal((await first.result).kind, "committed");
  const second = f.submit(back);
  first.cancel();
  await turn();
  assert.equal(f.calls[1].kind, "back");
  assert.equal(f.calls[1].input.state, team);
  assert.equal(f.calls[1].options.signal.aborted, false);
  f.calls[1].resolve(success(start));
  assert.equal((await second.result).kind, "committed");
  assert.deepEqual(f.commits, [start, team, start]);
  for (const state of f.commits) assert.ok(Object.isFrozen(state) && Object.isFrozen(state.answers));
});

test("ac_emb_19 start over during startup shares the load", async () => {
  const f = fixture();
  const warm = f.port.warmup();
  const first = f.submit(advance);
  await turn();
  const replacement = f.submit(reset);
  assert.equal((await first.result).kind, "cancelled");
  assert.equal(f.loads.length, 1);
  f.loads[0].ready();
  await warm;
  await turn();
  assert.deepEqual(f.calls.map(c => c.kind), ["start_over"]);
  f.calls[0].resolve(success(start));
  assert.equal((await replacement.result).kind, "committed");
});

test("ac_emb_19 start over replaces a call and a restart and fences late replies", async () => {
  const f = await running();
  const first = f.submit(advance);
  await turn();
  const restart = f.submit(reset);
  assert.equal((await first.result).kind, "cancelled");
  assert.ok(f.calls[0].options.signal.aborted);
  assert.deepEqual(f.retired, [f.loads[0].program]);
  await turn();
  const final = f.submit(reset);
  assert.equal((await restart.result).kind, "cancelled");
  f.loads[1].ready();
  await turn();
  assert.equal(f.calls[1].kind, "start_over");
  f.calls[1].resolve(success(start));
  assert.equal((await final.result).kind, "committed");
  f.calls[0].resolve(success(team));
  await turn();
  assert.deepEqual(f.commits, [start, start]);
  assert.equal(f.loads.length, 2);
});

test("ac_emb_19 cancel is request local and disposal settles calls and loads", async () => {
  const f = await running();
  const first = f.submit(advance);
  await turn();
  first.cancel();
  assert.equal((await first.result).kind, "cancelled");
  const next = f.submit(back);
  await turn();
  first.cancel();
  f.dispose();
  f.dispose();
  assert.ok(f.loads[1].options.signal.aborted);
  assert.equal((await next.result).kind, "disposed");
  f.loads[1].ready();
  await turn();
  assert.equal(f.retired.length, 2);
  const g = await running();
  const call = g.submit(advance);
  await turn();
  g.dispose();
  g.calls[0].resolve(success(team));
  assert.equal((await call.result).kind, "disposed");
  assert.equal((await g.submit(reset).result).kind, "disposed");
  assert.deepEqual(g.commits, [start]);
  assert.equal(g.retired.length, 1);
});

test("ac_emb_19 reject long answers before loading or calling", async () => {
  const f = fixture();
  const live = await running();
  for (const [field, max] of Object.entries({ name: 80, team: 80, attendance: 20, kit: 20, grouping: 20 })) {
    const answers = createAnswers({ ...emptyDraft(), [field]: "🙂".repeat(max + 1) });
    for (const kind of ["advance", "back"]) {
      const atLimit = createAnswers({ ...emptyDraft(), [field]: "🙂".repeat(max) });
      const request = live.port.submit({ kind, draft: atLimit.value });
      await turn();
      live.calls.at(-1).resolve(success(start));
      assert.equal((await request.result).kind, "committed");
      const result = await f.submit({ kind, draft: answers.value }).result;
      assert.equal(result.kind, "failed");
      assert.deepEqual(result.failure, { kind: "refused", reason: "draft_too_long", field, max });
    }
  }
  assert.equal(f.loads.length + f.calls.length, 0);
});

test("ac_emb_19_reject_overlong_goal_answers", async () => {
  const f = await running();
  for (const [field, max] of Object.entries(FIELD_LIMITS)) {
    for (const event of [advance, back, reset]) {
      const prior = f.commits.at(-1);
      const count = f.commits.length;
      const submit = async length => {
        const request = f.submit(event);
        await turn();
        const call = f.calls.at(-1);
        assert.equal(call.input.state, prior);
        if (event !== reset) assert.equal(call.input.draft, draft);
        const answers = createAnswers({ ...draft, [field]: "🙂".repeat(length) }).value;
        call.resolve(success(registration({ ...team, answers }).value));
        return request.result;
      };
      assert.deepEqual(await submit(max + 1), {
        kind: "failed", failure: { kind: "refused", reason: "draft_too_long", field, max },
      });
      assert.equal(f.commits.length, count);
      assert.equal((await submit(max)).kind, "committed");
      assert.equal(f.commits.length, count + 1);
    }
  }
  assert.equal(f.loads.length, 1);
});

test("ac_emb_19 reject bad pages and enforce encoded size inclusively", async () => {
  const f = await running();
  const fit = 4096 - encode(start).value.length;
  for (const [page, length, reason] of [
    ["other", 0, "invalid_page"], ["attendance", fit + 1, "state_too_large"], ["attendance", fit, null],
  ]) {
    const request = f.submit(advance);
    await turn();
    const value = registration({ ...start, page, problem: "x".repeat(length) }).value;
    f.calls.at(-1).resolve({ ...success(value), bytes: new Uint8Array() });
    const outcome = await request.result;
    if (reason) assert.equal(outcome.failure.reason, reason);
    else assert.equal(outcome.kind, "committed");
  }
  assert.equal(f.commits.length, 2);
});

test("ac_emb_19 live failures keep the program and retirement never replays", async () => {
  const f = await running();
  const first = f.submit(advance);
  await turn();
  f.calls[0].resolve(success(team));
  await first.result;
  for (const failure of [{ kind: "limit", reason: "resource_limit" }, deadline.failure]) {
    const action = f.submit(advance);
    await turn();
    f.calls.at(-1).resolve({ ok: false, failure });
    assert.deepEqual(await action.result, { kind: "failed", failure });
    assert.equal(f.loads.length, 1);
  }
  const retry = f.submit(back);
  await turn();
  f.loads[1].resolve(deadline);
  assert.equal((await retry.result).kind, "failed");
  const last = f.submit(back);
  await turn();
  f.loads[2].ready();
  await turn();
  assert.deepEqual(f.calls.map(c => c.kind), ["advance", "advance", "advance", "back"]);
  assert.equal(f.calls.at(-1).input.state, team);
  f.calls.at(-1).resolve(success(start));
  assert.equal((await last.result).kind, "committed");
  assert.deepEqual(f.commits, [start, team, start]);
});

test("p15c review 1 settle before notifying subscribers", async () => {
  const f = await running();
  const first = f.port.submit(advance);
  let second;
  const unsubscribe = f.port.onCommit(() => {
    unsubscribe();
    second = f.port.submit(back);
    first.cancel();
    throw new Error("subscriber failed");
  });
  await turn();
  f.calls[0].resolve(success(team));
  assert.equal((await first.result).kind, "committed");
  await turn();
  assert.equal(f.retired.length, 0);
  assert.equal(f.calls[1].input.state, team);
  f.calls[1].resolve(success(start));
  assert.equal((await second.result).kind, "committed");
});

test("p15c review 2 reentrant abort and disposal see final state", async () => {
  for (const action of ["replace", "cancel", "dispose", "deadline"]) {
    const f = await running();
    const first = f.port.submit(advance);
    await turn();
    let nested;
    const submit = () => { nested = f.port.submit(advance); };
    if (action === "deadline") {
      f.loads[0].program.dispose = submit;
      f.calls[0].resolve(deadline);
    } else {
      f.calls[0].options.signal.addEventListener("abort", submit);
    }
    let replacement;
    if (action === "replace") replacement = f.port.submit(reset);
    if (action === "cancel") first.cancel();
    if (action === "dispose") f.port.dispose();
    const outcome = action === "dispose" ? "disposed" : action === "deadline" ? "failed" : "cancelled";
    assert.equal((await first.result).kind, outcome);
    await turn();
    if (action === "dispose") {
      assert.equal((await nested.result).kind, "disposed");
      continue;
    }
    assert.equal(f.calls.length, 1, action);
    assert.equal(f.loads.length, 2, action);
    f.loads[1].ready();
    await turn();
    f.calls[1].resolve(success(start));
    if (replacement) {
      assert.equal((await Promise.race([nested.result, turn({ kind: "unsettled" })])).kind, "ignored");
      assert.equal((await replacement.result).kind, "committed");
    } else {
      assert.equal((await nested.result).kind, "committed");
    }
  }
  const f = fixture();
  const request = f.port.submit(advance);
  await turn();
  let nested;
  f.loads[0].options.signal.addEventListener("abort", () => {
    nested = f.port.submit(reset);
    request.cancel();
  });
  f.port.dispose();
  f.loads[0].ready();
  assert.equal((await request.result).kind, "disposed");
  assert.equal((await nested.result).kind, "disposed");
  await turn();
  assert.equal(f.retired.length, 1);
});

test("p15c review 3 capture the admitted event before returning", async () => {
  const f = await running();
  const event = { ...advance };
  const request = f.port.submit(event);
  event.kind = "back";
  event.draft = createAnswers({ ...emptyDraft(), name: "x".repeat(81) }).value;
  await turn();
  assert.equal(f.calls[0].kind, "advance");
  assert.equal(f.calls[0].input.draft.name, "Ada");
  f.calls[0].resolve(success(team));
  assert.equal((await request.result).kind, "committed");
  let nested;
  const outer = f.port.submit({
    kind: "back",
    get draft() {
      nested = f.port.submit(advance);
      return draft;
    },
  });
  await turn();
  assert.equal(f.calls[1].kind, "advance");
  assert.equal((await outer.result).kind, "ignored");
  f.calls[1].resolve(success(team));
  assert.equal((await nested.result).kind, "committed");
});
