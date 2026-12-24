import assert from "node:assert/strict";
import test from "node:test";
import { initial, reduce, session, replay, tabs, visiblePanel } from "./state.ts";

const apply = (state, ...events) => events.reduce(reduce, state);
const open = { kind: "open", shared: false, hint: true };
const edit = { kind: "edit", modified: true, undo: false };
const due = ({ epoch, generation, revision }) => ({ kind: "due", epoch, generation, revision });
const explicit = operation => ({ kind: "explicit", operation });
const finish = ({ active }, problems = false) => ({
  kind: "finish", epoch: active.epoch, revision: active.revision, generation: active.generation, requestId: active.requestId,
  report: active.requestId, status: "Check finished", problems,
});
const drained = ({ active: { epoch, revision, generation, requestId } }) =>
  ({ kind: "drained", epoch, revision, generation, requestId });
const edited = apply(initial, open, edit);
const checking = reduce(edited, due(edited));

test("p7p1b_r3_3 explicit Preview precedes the newest due Check", () => {
  const manual = reduce(edited, explicit("Check"));
  const next = reduce(manual, edit);
  const queued = apply(next, due(next), explicit("Run"), explicit("Preview"));
  assert.equal(queued.active, manual.active);
  const preview = reduce(queued, drained(manual));
  assert.equal(preview.check, "");
  assert.equal(preview.active.kind, "Preview");
  for (const event of [finish(preview), { kind: "cancel" }]) {
    const latest = reduce(preview, event);
    assert.equal(latest.active.kind, "Check");
    assert.equal(latest.active.revision, next.revision);
    assert.equal(reduce(latest, finish(latest)).active, undefined);
  }
  const autoNext = reduce(checking, edit);
  const autoPreview = reduce(apply(autoNext, due(autoNext), explicit("Preview")), drained(checking));
  assert.equal(autoPreview.active.kind, "Preview");
  assert.equal(reduce(autoPreview, finish(autoPreview)).active.revision, autoNext.revision);
});

test("p7p1b_r3_4 refusal preserves pending work before and after debounce", () => {
  const reserved = reduce(edited, { kind: "reserve" });
  assert.deepEqual(reduce(reserved, { kind: "release" }), edited);
  assert.deepEqual(apply(reserved, due(edited), { kind: "release" }), checking);
});

test("p7p1b_r3_7 replacement fences stale completions, ticks and timers", () => {
  const interrupted = apply(checking, edit, explicit("Preview"));
  for (const event of [open, { kind: "gallery" }, { kind: "invalidate" }]) {
    const next = reduce(interrupted, event);
    assert.equal(next.generation, String(BigInt(interrupted.generation) + 1n));
    assert.equal(next.status, "Ready");
    for (const key of ["active", "pendingCheck", "queuedExplicit"]) assert.equal(next[key], undefined);
    assert.equal(apply(next, finish(checking), due(interrupted)), next);
    const current = reduce(next, explicit("Check"));
    const stale = { ...finish(current), generation: checking.generation };
    assert.equal(apply(current, stale, { ...stale, kind: "tick", elapsed: "12" },
      { ...finish(current), requestId: checking.active.requestId }), current);
  }
});

test("a manual Check consumes the debounce and a Run needs a successful preflight", () => {
  const preflight = reduce(edited, explicit("Run"));
  assert.equal(preflight.active.kind, "Check");
  assert.equal(reduce(preflight, finish(preflight, true)).active, undefined);
  const run = reduce(preflight, finish(preflight));
  assert.equal(run.active.kind, "Run");
  assert.equal(apply(run, finish(run), due(edited)).active, undefined);
  const manual = reduce(edited, explicit("Check"));
  assert.equal(apply(manual, due(edited), finish(manual)).active, undefined);
});

test("an edit invalidates earlier timers and queued intents without interrupting Check", () => {
  const next = apply(checking, explicit("Preview"), edit, edit);
  assert.equal(next.active, checking.active);
  assert.equal(apply(next, due(edited), drained(checking)).active, undefined);
  const preview = reduce(checking, explicit("Preview"));
  const done = reduce(preview, finish(checking));
  assert.equal(done.active.kind, "Preview");
  assert.equal(reduce(done, { kind: "cancel" }).active, undefined);
});

test("p7p1b_r4_1 Run interrupts only automatic Checks, including stale ones", () => {
  for (const current of [checking, reduce(checking, edit)]) {
    const preflight = reduce(current, explicit("Run"));
    assert.notEqual(preflight.active, checking.active);
    assert.equal(checking.active.automatic, true);
    assert.equal(preflight.active.automatic, false);
    assert.equal(preflight.active.revision, current.revision);
    assert.equal(preflight.active.runAfter, true);
    assert.equal(reduce(preflight, finish(checking)), preflight);
    assert.equal(reduce(preflight, finish(preflight)).active.kind, "Run");
  }
  const manual = reduce(edited, explicit("Check"));
  const waiting = reduce(manual, explicit("Run"));
  assert.equal(waiting.active, manual.active);
  assert.equal(reduce(waiting, finish(manual)).active.runAfter, true);
});

test("p7p1b_r4_2 Run owns preflight until cancellation or problems", () => {
  const preflight = reduce(edited, explicit("Run"));
  assert.equal(preflight.required, "Run");
  assert.equal(preflight.status, "Run");
  const stopped = reduce(preflight, { kind: "cancel" });
  assert.equal(stopped.status, "Run stopped by the user after 0 s");
  assert.equal(stopped.active, undefined);
  assert.equal(reduce(stopped, finish(preflight)), stopped);
  assert.equal(reduce(preflight, finish(preflight, true)).required, "Check");
});

test("p7p1b_r4_3 overlapping admissions schedule only after the final release", () => {
  const reserve = { kind: "reserve" }, release = { kind: "release" };
  const both = apply(edited, reserve, reserve, due(edited));
  const waiting = reduce(both, release);
  assert.equal(waiting.active, undefined);
  assert.deepEqual(reduce(waiting, release), checking);
  for (const event of [open, { kind: "gallery" }, { kind: "invalidate" }]) {
    const next = apply(both, event, release, explicit("Check"));
    assert.equal(next.active, undefined);
    assert.equal(reduce(next, release).active.kind, "Check");
  }
});

test("p7p1b_r5_1 Check during Run preflight is a no-op", () => {
  const preflight = reduce(edited, explicit("Run"));
  const same = reduce(preflight, explicit("Check"));
  assert.equal(same, preflight);
  const run = reduce(same, finish(preflight));
  assert.equal(run.active.kind, "Run");
  assert.equal(reduce(run, finish(run)).active, undefined);
});

test("p7p1b_r5_2 edit during Run preflight lets it finish and runs the newest revision", () => {
  const preflight = reduce(edited, explicit("Run"));
  const next = reduce(preflight, edit);
  assert.equal(next.active, preflight.active);
  assert.equal(next.status, "Run");
  const latest = reduce(next, drained(preflight));
  assert.equal(latest.check, "");
  assert.equal(latest.required, "Run");
  assert.equal(latest.active.kind, "Check");
  assert.equal(latest.active.runAfter, true);
  assert.equal(latest.active.revision, next.revision);
  const run = reduce(latest, finish(latest));
  assert.equal(run.active.kind, "Run");
  assert.equal(run.active.revision, next.revision);
  assert.equal(apply(run, finish(run), due(next)).active, undefined);
  const stopped = reduce(next, { kind: "cancel" });
  assert.equal(stopped.active, undefined);
  assert.equal(stopped.queuedExplicit, undefined);
  assert.equal(stopped.status, "Run stopped by the user after 0 s");
});

test("p7p2a build disclosure, approval, publish bumps generation once, and revert clears previous lock", () => {
  const disclosing = apply(edited, select("Trace"), explicit("Build"));
  assert.equal(disclosing.active.kind, "Build");
  assert.equal(disclosing.active.phase, "disclosing");
  // Single flight: a duplicate explicit Build while active is a no-op.
  assert.equal(reduce(disclosing, explicit("Build")), disclosing);
  // Ticks do not advance elapsed before approval.
  assert.equal(reduce(disclosing, {
    kind: "tick", generation: disclosing.generation, requestId: disclosing.active.requestId, elapsed: "5",
  }), disclosing);
  const pending = reduce(disclosing, {
    kind: "disclosed", generation: disclosing.generation, requestId: disclosing.active.requestId, buildMs: "90000",
  });
  assert.equal(pending.active.phase, "pending_approval");
  assert.equal(pending.buildDeadline, 90);
  const inFlight = reduce(pending, {
    kind: "approve_build", generation: pending.generation, requestId: pending.active.requestId,
  });
  assert.equal(inFlight.active.phase, "in_flight");
  const ticked = reduce(inFlight, {
    kind: "tick", generation: inFlight.generation, requestId: inFlight.active.requestId, elapsed: "12",
  });
  assert.equal(ticked.elapsed, 12);
  const published = reduce(ticked, {
    kind: "finish", generation: ticked.generation, requestId: ticked.active.requestId,
    report: ticked.active.requestId, status: "Build finished", problems: false, published: true,
  });
  assert.equal(published.generation, String(BigInt(ticked.generation) + 1n));
  assert.equal(published.active, undefined);
  assert.equal(published.hasPreviousLock, true);
  assert.equal(published.required, "Lock");
  assert.equal(published.selected, "Trace");
  // Stale completion from pre-publish generation is ignored.
  assert.equal(reduce(published, {
    kind: "finish", generation: ticked.generation, requestId: ticked.active.requestId,
    report: 99, status: "stale", problems: false, published: true,
  }), published);
  const reverted = reduce(published, { kind: "revert_lock" });
  assert.equal(reverted.generation, String(BigInt(published.generation) + 1n));
  assert.equal(reverted.hasPreviousLock, false);
  assert.equal(reverted.status, "Reverted to previous lock");
});

test("p7p2a edit, cancel, failure or key change invalidates queued, pending and in-flight Build", () => {
  // Queued behind a manual Check: edit clears queued Build (zero dispatch).
  const manual = reduce(edited, explicit("Check"));
  const queued = reduce(manual, explicit("Build"));
  assert.equal(queued.queuedExplicit.kind, "Build");
  const editedQueued = reduce(queued, edit);
  assert.equal(editedQueued.queuedExplicit, undefined);
  assert.equal(reduce(editedQueued, drained(manual)).active, undefined);

  // Queued cancel clears queued Build.
  const cancelledQueued = reduce(apply(edited, { kind: "reserve" }, explicit("Build")), { kind: "cancel" });
  assert.equal(cancelledQueued.queuedExplicit, undefined);
  assert.equal(reduce(cancelledQueued, { kind: "release" }).active, undefined);

  // Pending disclosure cancelled on edit, cancel or key_changed.
  const disclosing = reduce(edited, explicit("Build"));
  const pending = reduce(disclosing, {
    kind: "disclosed", generation: disclosing.generation, requestId: disclosing.active.requestId, buildMs: "90000",
  });
  assert.equal(reduce(pending, edit).active, undefined);
  assert.equal(reduce(pending, { kind: "cancel" }).active, undefined);
  assert.equal(reduce(pending, { kind: "key_changed" }).active, undefined);

  // In-flight Build cancelled on edit, cancel, key_changed or failure without generation bump.
  const inFlight = reduce(pending, {
    kind: "approve_build", generation: pending.generation, requestId: pending.active.requestId,
  });
  for (const ev of [edit, { kind: "cancel" }, { kind: "key_changed" }]) {
    const stopped = reduce(inFlight, ev);
    assert.equal(stopped.active, undefined);
    assert.equal(stopped.generation, inFlight.generation);
    assert.equal(stopped.hasPreviousLock, false);
  }
  const failed = reduce(inFlight, {
    kind: "finish", generation: inFlight.generation, requestId: inFlight.active.requestId,
    report: inFlight.active.requestId, status: "Build failed", problems: true, published: false,
  });
  assert.equal(failed.active, undefined);
  assert.equal(failed.generation, inFlight.generation);
  assert.equal(failed.hasPreviousLock, false);
});

test("p7p2a_f4 queued explicit Run and Preview survive lock publication and run against the new generation", () => {
  const disclosing = reduce(edited, explicit("Build"));
  const pending = reduce(disclosing, {
    kind: "disclosed", generation: disclosing.generation, requestId: disclosing.active.requestId, buildMs: "90000",
  });
  const inFlight = reduce(pending, {
    kind: "approve_build", generation: pending.generation, requestId: pending.active.requestId,
  });

  // Queue Run while Build is in flight, then publish the new lock.
  const queuedRun = reduce(inFlight, explicit("Run"));
  assert.deepEqual(queuedRun.queuedExplicit, { kind: "Run", revision: inFlight.revision });
  const afterRunPublish = reduce(queuedRun, {
    kind: "finish", generation: inFlight.generation, requestId: inFlight.active.requestId,
    report: inFlight.active.requestId, status: "Build finished", problems: false, published: true,
  });
  assert.equal(afterRunPublish.generation, String(BigInt(inFlight.generation) + 1n));
  assert.equal(afterRunPublish.hasPreviousLock, true);
  assert.equal(afterRunPublish.queuedExplicit, undefined);
  assert.equal(afterRunPublish.active.kind, "Check");
  assert.equal(afterRunPublish.active.runAfter, true);
  assert.equal(afterRunPublish.active.automatic, false);
  assert.equal(afterRunPublish.active.generation, String(BigInt(inFlight.generation) + 1n));
  assert.equal(afterRunPublish.active.revision, inFlight.revision);
  assert.equal(afterRunPublish.required, "Run");
  const running = reduce(afterRunPublish, finish(afterRunPublish));
  assert.equal(running.active.kind, "Run");
  assert.equal(running.active.generation, String(BigInt(inFlight.generation) + 1n));

  // Queue Preview while Build is in flight, then publish the new lock.
  const queuedPreview = reduce(inFlight, explicit("Preview"));
  const afterPreviewPublish = reduce(queuedPreview, {
    kind: "finish", generation: inFlight.generation, requestId: inFlight.active.requestId,
    report: inFlight.active.requestId, status: "Build finished", problems: false, published: true,
  });
  assert.equal(afterPreviewPublish.generation, String(BigInt(inFlight.generation) + 1n));
  assert.equal(afterPreviewPublish.hasPreviousLock, true);
  assert.equal(afterPreviewPublish.active.kind, "Preview");
  assert.equal(afterPreviewPublish.active.generation, String(BigInt(inFlight.generation) + 1n));
});

test("p7p2b paste lifecycle: prompt, retry, resume, key isolation, cancel/edit discard, switch from direct, and queued op survives publish", () => {
  const prep = reduce(edited, { kind: "explicit", operation: "Build", mode: "paste" });
  assert.equal(prep.active.kind, "Build");
  assert.equal(prep.active.mode, "paste");
  assert.equal(prep.active.phase, "paste_preparing");

  // Key changes never affect paste builds.
  assert.equal(reduce(prep, { kind: "key_changed" }), prep);

  // Receive prompt for goal 1 of 2.
  const awaiting1 = reduce(prep, {
    kind: "paste_prompt", generation: prep.generation, requestId: prep.active.requestId,
    goalIndex: "1", goalTotal: "2", attempt: "0",
  });
  assert.equal(awaiting1.active.phase, "paste_awaiting");
  assert.equal(awaiting1.status, "Paste · goal 1 of 2");
  assert.equal(reduce(awaiting1, { kind: "key_changed" }), awaiting1);

  // Submit reply -> verifying -> stale refusal returns to awaiting.
  const verifying1 = reduce(awaiting1, {
    kind: "paste_submit", submission: "1", generation: awaiting1.generation, requestId: awaiting1.active.requestId,
  });
  assert.equal(verifying1.active.phase, "paste_verifying");
  const afterStale = reduce(verifying1, {
    kind: "paste_stale", submission: "1", generation: verifying1.generation, requestId: verifying1.active.requestId,
  });
  assert.equal(afterStale.active.phase, "paste_awaiting");

  // Retry prompt on goal 1 of 2.
  const retry1 = reduce(verifying1, {
    kind: "paste_prompt", generation: verifying1.generation, requestId: verifying1.active.requestId,
    goalIndex: "1", goalTotal: "2", attempt: "1",
  });
  assert.equal(retry1.active.phase, "paste_awaiting");
  assert.equal(retry1.status, "Paste · retry goal 1 of 2");

  // Edit or cancel discards staged paste generation without bumping generation or setting hasPreviousLock.
  for (const ev of [edit, { kind: "cancel" }]) {
    const discarded = reduce(retry1, ev);
    assert.equal(discarded.active, undefined);
    assert.equal(discarded.generation, retry1.generation);
    assert.equal(discarded.hasPreviousLock, false);
  }

  // Queued explicit Run survives paste publication and runs on the new lock generation.
  const queuedRun = reduce(verifying1, explicit("Run"));
  assert.deepEqual(queuedRun.queuedExplicit, { kind: "Run", revision: verifying1.revision });
  const published = reduce(queuedRun, {
    kind: "finish", generation: verifying1.generation, requestId: verifying1.active.requestId,
    report: verifying1.active.requestId, status: "Build finished", problems: false, published: true,
  });
  assert.equal(published.generation, String(BigInt(verifying1.generation) + 1n));
  assert.equal(published.hasPreviousLock, true);
  assert.equal(published.active.kind, "Check");
  assert.equal(published.active.runAfter, true);
  assert.equal(published.active.generation, String(BigInt(verifying1.generation) + 1n));

  // Switch from direct build to paste cancels direct build and starts paste with a fresh requestId.
  const direct = reduce(edited, explicit("Build"));
  const directPending = reduce(direct, {
    kind: "disclosed", generation: direct.generation, requestId: direct.active.requestId, buildMs: "90000",
  });
  const switched = reduce(directPending, { kind: "switch_to_paste" });
  assert.equal(switched.active.kind, "Build");
  assert.equal(switched.active.mode, "paste");
  assert.equal(switched.active.phase, "paste_preparing");
  assert.notEqual(switched.active.requestId, directPending.active.requestId);
});

function live() {
  const store = session();
  let current;
  store.subscribe(value => current = value);
  return { ...store, read: () => current };
}

// Made under the latest requirement unless a test holds an older id.
const select = (panel, { requirement } = initial) => ({ kind: "select", panel, requirement });
const requirePanel = panel => ({ kind: "require_panel", panel });

test("r_web_04 host moves preserve selection and a later tab wins", () => {
  assert.equal(initial.selected, "Check");
  assert.equal(initial.required, undefined);
  assert.equal(visiblePanel(initial.selected, initial.required, true), "Check");
  for (const event of [open, { kind: "gallery" }, { kind: "reset" },
    requirePanel("Preview"), requirePanel("Lock"), requirePanel("Code")]) {
    const moved = apply(initial, select("Trace"), event);
    assert.equal(moved.requirement, "1");
    const late = reduce(moved, select("Lock"));
    assert.equal(late.selected, "Lock");
    assert.equal(late.required, moved.required, "an older selection commits without showing");
    assert.equal(moved.selected, "Trace");
    assert.equal(moved.required, event.panel ?? "Code");
    for (const panel of tabs) {
      const picked = reduce(moved, select(panel, moved));
      assert.equal(picked.selected, panel);
      assert.equal(picked.required, undefined);
      assert.equal(visiblePanel(picked.selected, picked.required, true), panel);
      assert.equal(visiblePanel(picked.selected, picked.required, false), panel === "Code" ? "Check" : panel);
    }
  }
});

test("r_web_04 an automatic completion records whether the page showed Code through eviction and replay", () => {
  for (const onCode of [true, false]) {
    for (const evicted of [false, true]) {
      const store = live();
      const send = event => assert(store.dispatch(event));
      send(open);
      if (!onCode) send(requirePanel("Code"));
      else send(select("Trace", store.read()));
      send(edit);
      send(due(store.read()));
      const before = store.read();
      send({ ...finish(before, true), onCode });
      const after = store.read();
      // Only the reported panel separates the two moves: the committed state says the opposite in both.
      assert.deepEqual([after.required, after.selected], [onCode ? before.required : "Check", before.selected]);
      assert.equal(store.log.events.at(-1).event.onCode, onCode);
      if (evicted) for (let i = 0; i < 1000; i++) send({ kind: "split", split: String(30 + i % 41) });
      assert.equal(store.log.events.some(({ event }) => event?.kind === "finish"), !evicted);
      assert.deepEqual(replay(store.log), store.read());
      assert.equal(replay(store.log).required, after.required);
    }
  }
});

test("r_web_04 automatic problems respect Code and Run moves once", () => {
  for (const state of [checking, reduce(checking, select("Code", checking))]) {
    const result = reduce(state, finish(state, true));
    assert.equal(visiblePanel(result.selected, result.required, true), "Code");
    assert.equal(result.check, state.active.requestId);
  }
  const other = apply(checking, select("Trace", checking), finish(checking, true));
  assert.equal(other.required, "Check");
  assert.equal(other.selected, "Trace");
  // The page reports a selection still waiting for its commit, in both directions.
  const onCode = reduce(other, { kind: "require_panel", panel: "Code" });
  for (const [state, shown] of [[checking, false], [onCode, true]]) {
    const next = reduce({ ...state, active: checking.active }, { ...finish(checking, true), onCode: shown });
    assert.equal(next.required, shown ? "Code" : "Check");
  }
  const trace = apply(checking, select("Trace", checking));
  assert.equal(reduce(trace, { ...finish(checking, true), onCode: true }).required, undefined);
  const manual = reduce(edited, explicit("Check"));
  assert.equal(reduce(manual, finish(manual, true)).required, "Check");
  assert.equal(reduce(manual, { ...finish(manual, true), onCode: true }).required, "Check", "explicit checks always move");
  const run = apply(edited, select("Trace", edited), explicit("Run"));
  assert.equal(run.required, "Run");
  assert.equal(run.selected, "Trace");
  const picked = reduce(run, select("Code", run));
  const restarted = apply(picked, edit, drained(run));
  for (const state of [picked, restarted]) {
    assert.equal(visiblePanel(state.selected, state.required, true), "Code");
    const running = reduce(state, finish(state));
    assert.equal(running.active.kind, "Run");
    assert.equal(visiblePanel(running.selected, running.required, true), "Code");
  }
});

test("r_web_04 a later selection cancels only the queued Run panel move across eviction", () => {
  for (const kind of ["Check", "Build"]) {
    for (const picked of [false, true]) {
      const { dispatch, read, log } = live();
      dispatch(explicit(kind));
      dispatch(explicit("Run"));
      assert.equal(read().active.kind, kind);
      assert.equal(read().queuedExplicit.kind, "Run");
      // A commit alone may belong to a tab action made before the press.
      dispatch(select("Trace", read()));
      assert.equal(read().queuedExplicit.skipPanel, undefined);
      if (picked) dispatch({ kind: "keep_panel" });
      for (let i = 0; i < 1000; i++) dispatch({ kind: "split", split: "48" });
      assert.equal(log.checkpoint.queuedExplicit.kind, "Run");
      assert.equal(log.checkpoint.selected, "Trace");
      assert.deepEqual(replay(log), read());
      dispatch({ ...finish(read()), status: kind === "Build" ? "Build failed" : "Check finished" });
      assert.equal(read().active.runAfter, true);
      assert.equal(read().required, picked ? undefined : "Run");
      dispatch(finish(read()));
      assert.equal(read().active.kind, "Run");
      assert.equal(read().required ?? read().selected, picked ? "Trace" : "Run");
      assert.deepEqual(replay(log), read());
      dispatch({ ...finish(read()), status: "Run finished" });
      dispatch(explicit("Run"));
      assert.equal(read().required, "Run");
      assert.deepEqual(replay(log), read());
    }
  }
});

test("ac_web_04 closed panel events survive replay and eviction", () => {
  const { dispatch, read, log, counts } = live();
  for (const panel of ["Run", "Check", "Trace", "unknown", "__proto__"]) {
    assert.equal(dispatch(requirePanel(panel)), false);
  }
  assert.equal(counts.refused, 5);
  assert.equal(log.events.length, 0);
  assert.equal(log.version, "stage0/6");
  assert.throws(() => replay({ ...log, version: "stage0/5" }), /version/);
  dispatch(select("Trace"));
  for (const panel of ["Preview", "Code", "Lock"]) {
    assert.ok(dispatch(requirePanel(panel)));
    assert.equal(read().required, panel);
    assert.deepEqual(replay(log), read());
  }
  for (let i = 0; i < 1000; i++) dispatch({ kind: "split", split: "48" });
  assert.equal(log.checkpoint.selected, "Trace");
  assert.equal(log.checkpoint.required, "Lock");
  assert.equal(log.checkpoint.requirement, "3");
  assert.deepEqual(replay(log), read());
  dispatch(select("Run"));
  assert.equal(replay(log).required, "Lock");
  dispatch(select("Run", read()));
  assert.equal(replay(log).required, undefined);
  dispatch({ kind: "reset" });
  assert.equal(replay(log).requirement, "4");
  assert.deepEqual(replay(log), read());
});

test("ac_web_04 exact records refuse malformed events and redact host data", () => {
  const { dispatch, read, counts, log } = live();
  dispatch(explicit("Check"));
  const before = read();
  const completion = finish(before);
  const tick = { ...drained(before), kind: "tick", elapsed: "2" };
  const invalid = [
    null, [], {}, { kind: "constructor" }, { kind: "unknown" }, { kind: "edit", modified: true },
    { ...edit, undo: "false" }, { ...completion, status: "secret" }, { ...completion, report: "secret" },
    { ...completion, requestId: 1 }, { ...completion, revision: undefined }, { ...completion, generation: 0 },
    { ...edit, [Symbol()]: true }, { kind: "settings", theme: "secret", font: "Menlo", size: "16" },
    { kind: "select", panel: "secret", requirement: "0" }, { kind: "select", panel: "Run" },
    { kind: "select", panel: "Run", requirement: "secret" }, { kind: "keep_panel", panel: "secret" }, { kind: "filter", selector: "secret" },
    ...["buffer", "key", "diagnostics", "result", "prompt", "disclosure"].map(k => ({ ...edit, [k]: "secret" })),
    ...[0, 1.5, NaN, Infinity, "01", "-1", "1e1", "18446744073709551616", new Date(), new Map(),
      ["1"], { tag: "some", value: "1" }].map(elapsed => ({ ...tick, elapsed })),
  ];
  for (const event of invalid) dispatch(event);
  assert.equal(counts.refused, invalid.length);
  assert.equal(read(), before);
  assert.equal(log.events.length, 1);
  dispatch(tick);
  tick.elapsed = "secret";
  dispatch(completion);
  dispatch({ kind: "split", split: "18446744073709551615" });
  assert.equal(read().split, 70);
  assert.equal(read().check, "1");
  assert.doesNotMatch(JSON.stringify(log), /secret/);
  assert.deepEqual(replay(log), read());
});

test("ac_web_04 serial edit discards stale completions before releasing the Check slot", () => {
  const { subscribe, dispatch, read, counts, log } = live();
  let sent = false;
  subscribe(state => {
    if (!state.active || sent) return;
    sent = true;
    dispatch(edit);
    // p7p1b_r1_11: the held Check still owns the timer after an edit.
    dispatch({ ...drained(state), kind: "tick", elapsed: "1" });
    dispatch(finish(state));
    dispatch(drained(state));
  });
  dispatch(explicit("Check"));
  assert.deepEqual(log.events.map(e => e.event.kind), ["explicit", "edit", "tick", "drained"]);
  assert.equal(counts.discarded, 1);
  assert.equal(read().elapsed, 1);
  dispatch(due(read()));
  const current = read();
  const done = finish(current);
  for (const name of ["generation", "revision", "requestId"]) dispatch({ ...done, [name]: "99" });
  assert.equal(read(), current);
  assert.equal(counts.discarded, 4);
  dispatch(done);
  assert.equal(read().check, current.active.requestId);
  assert.deepEqual(replay(log), read());
});

test("ac_web_04 duplicate discard and reset fence reused identities", () => {
  const { dispatch, counts, read, log } = live();
  const first = { ...explicit("Check"), eventId: "7" };
  dispatch(first);
  dispatch(first);
  assert.equal(counts.discarded, 1);
  dispatch(select("Run"));
  dispatch(log.events.at(-1).event);
  assert.equal(counts.discarded, 2);
  const old = finish(read());
  dispatch({ kind: "reset" });
  assert.deepEqual(read(), { ...initial, selected: "Run", required: "Code", requirement: "1", epoch: "1" });
  dispatch(first);
  dispatch(old);
  dispatch({ ...edit, epoch: "0" });
  assert.equal(counts.discarded, 4);
  assert.equal(read().active.requestId, old.requestId);
  assert.deepEqual(replay(log), read());
  assert.throws(() => replay({ ...log, version: "wrong" }), /version/);
});

test("ac_web_04 oldest whole events advance checkpoint at both caps", () => {
  const { dispatch, read, log, counts } = live();
  dispatch({ ...edit, eventId: "9" });
  for (let i = 0; i < 1000; i++) dispatch({ kind: "split", split: "48" });
  assert.equal(log.events.length, 1000);
  assert.equal(log.checkpoint.revision, "1");
  dispatch({ ...edit, eventId: "9" });
  assert.equal(counts.discarded, 1);
  assert.deepEqual(replay(log), read());
  const max = "18446744073709551615";
  dispatch({ kind: "explicit", operation: "Build", mode: "paste" });
  for (let i = 0; i < 1000; i++) {
    dispatch({ ...drained(read()), kind: "paste_prompt", goalIndex: max, goalTotal: max, attempt: max,
      eventId: "00000000-0000-4000-8000-" + String(i).padStart(12, "0") });
  }
  assert.equal(counts.refused, 0);
  assert.ok(Buffer.byteLength(JSON.stringify(log)) <= 256 * 1024);
  assert.ok(log.events.length > 0 && log.events.length < 1000);
  assert.deepEqual(replay(log), read());
});

import { host } from "./host.ts";
import { get } from "svelte/store";

const draft = { source: "", lock: "", input: "", artifacts: [], id: "test" };
function page(overrides = {}) {
  const app = host({
    onReplacement() {}, onKeyChange() {}, unload() {}, cancel() {}, ready() {}, grant: () => ({ grant: true }), ...overrides,
  }, "test");
  app.install(draft);
  return app;
}

test("ac_web_04 finding_1 page receives read-only views", () => {
  const app = page();
  for (const key of ["buildFeedback", "disclosure", "pastePrompt", "pasteError", "lockMarks", "builtArtifacts", "testedArtifacts"]) {
    assert.deepEqual(Object.keys(app[key]), ["subscribe"]);
  }
  assert.deepEqual(Object.keys(app.results), ["get"]);
  assert.equal(app.results.set, undefined);
});

test("ac_web_04_finding_2_redelivery", async () => {
  const prompt = { goal_index: 1, goal_total: 2, attempt: 0 };
  const app = page({ beginPaste: () => ({
    prompt, cancel() {},
    submit(reply) {
      if (reply === "stale") throw Error("stale_handle");
      return { kind: "prompt", prompt: { ...prompt, attempt: reply === "retry" ? 1 : 0 } };
    },
  }) });
  app.startPaste();
  await new Promise(resolve => setImmediate(resolve));
  const { log, counts } = app.state;
  const prompts = () => log.events.filter(({ event }) => event.kind === "paste_prompt");
  assert.equal(prompts().length, 1);
  await app.submitPasteReply("redeliver");
  assert.equal(prompts().length, 1);
  assert.equal(counts.discarded, 1);
  assert.equal(get(app.state).active.phase, "paste_awaiting");
  for (const reply of ["stale", "stale", "retry"]) await app.submitPasteReply(reply);
  assert.deepEqual(prompts().map(({ event }) => event.attempt), ["0", "1"]);
  assert.equal(counts.discarded, 1);
  assert.equal(counts.refused, 0);
  assert.deepEqual(replay(log), get(app.state));
});

test("ac_web_04 settings are pure and isolated from host transitions", () => {
  const before = Object.freeze({ ...initial, settings: Object.freeze({ ...initial.settings }) });
  const event = Object.freeze({ kind: "settings", theme: "dark", font: "Menlo", size: "20" });
  const after = reduce(before, event);
  assert.deepEqual(after.settings, { theme: "dark", font: "Menlo", size: 20 });
  assert.deepEqual(reduce(before, event), after);
  for (const key of Object.keys(before)) {
    if (key !== "settings") assert.equal(after[key], before[key], key);
  }
  const resized = reduce(after, { kind: "split", split: "42" });
  assert.equal(resized.settings, after.settings);
  assert.equal(reduce(resized, { kind: "reset" }).settings, after.settings);
});

test("ac_web_04 finding_3 activation and reset preserve display and undo", () => {
  const app = { state: session() };
  const { dispatch } = app.state;
  const display = { settings: { theme: "dark", font: "Menlo", size: 20 }, split: 42 };
  dispatch({ kind: "settings", theme: "dark", font: "Menlo", size: "20" });
  dispatch({ kind: "split", split: "42" });
  dispatch(open);
  assert.equal(get(app.state).epoch, "1");
  dispatch({ kind: "gallery" });
  assert.equal(get(app.state).epoch, "2");
  dispatch(explicit("Check"));
  dispatch({ kind: "reset" });
  assert.deepEqual(get(app.state), { ...initial, ...display, required: "Code", requirement: "3", epoch: "3" });
  dispatch({ ...edit, undo: true });
  assert.equal(get(app.state).undo, true);
  dispatch(edit);
  assert.equal(get(app.state).undo, false);
  assert.deepEqual(replay(app.state.log), get(app.state));
});

test("ac_web_04 finding_6 refused completion ends Build safely", async () => {
  for (const ms of [1500.5, 1e21]) {
    const app = page({ beginBuild: () => ({ disclosure: { build_ms: ms }, cancel() {} }) });
    app.startBuild("test");
    await new Promise(resolve => setImmediate(resolve));
    const state = get(app.state);
    if (ms === 1500.5) {
      assert.equal(state.active?.phase, "pending_approval");
      assert.equal(app.state.log.events.at(-1).event.buildMs, "1500");
    } else {
      assert.equal(state.active, undefined);
      assert.equal(state.status, "Build failed");
      assert.equal(app.state.counts.refused, 1);
      assert.equal(get(app.disclosure), undefined);
    }
    assert.equal(app.state.dispatch({ kind: "bad" }), false);
    assert.equal(app.state.dispatch(edit), true);
  }
});

test("p7p4b demo events keep generation and status in Stage 0 and fence on a demo-scoped revision", () => {
  const live = session();
  const { dispatch } = live;
  let state;
  live.subscribe(next => { state = next; });
  dispatch({ kind: "open", shared: false, hint: false });
  assert.equal(dispatch({ kind: "demo_step", demo: "cart", rev: "0", from: "0" }), false);
  assert.equal(dispatch({ kind: "demo_activate", demo: "cart" }), true);
  assert.deepEqual(state.demos.cart, { generation: "0", revision: "0", status: "idle" });
  assert.equal(dispatch({ kind: "demo_step", demo: "cart", rev: "0", from: "0" }), true);
  assert.equal(state.demos.cart.status, "stepping");
  // The editor's revision changes with every keystroke and never discards a demo step.
  dispatch({ kind: "edit", modified: true, undo: false });
  assert.equal(dispatch({ kind: "demo_commit", demo: "cart", rev: "0", from: "0" }), true);
  assert.deepEqual(state.demos.cart, { generation: "1", revision: "0", status: "idle" });
  // A commit from an older generation or an older demo revision is stale.
  assert.equal(dispatch({ kind: "demo_commit", demo: "cart", rev: "0", from: "0" }), false);
  assert.equal(dispatch({ kind: "demo_reset", demo: "cart" }), true);
  assert.deepEqual(state.demos.cart, { generation: "0", revision: "1", status: "idle" });
  assert.equal(dispatch({ kind: "demo_commit", demo: "cart", rev: "0", from: "0" }), false);
  dispatch({ kind: "demo_failed", demo: "cart", rev: "1", from: "0", code: "timeout" });
  assert.equal(state.demos.cart.status, "failed");
  dispatch({ kind: "demo_failed", demo: "cart", rev: "1", from: "0", code: "disabled" });
  assert.equal(state.demos.cart.status, "disabled");
  // Exact records: unknown demo ids, codes and extra fields are refused, and a new epoch forgets the demos.
  for (const bad of [{ kind: "demo_activate", demo: "Cart" }, { kind: "demo_activate", demo: "cart", x: "1" },
    { kind: "demo_failed", demo: "cart", rev: "1", from: "0", code: "free text" },
    { kind: "demo_step", demo: "cart", rev: "01", from: "0" }]) assert.equal(dispatch(bad), false);
  assert.equal(dispatch({ kind: "demo_activate", demo: "constructor" }), true);
  assert.equal(dispatch({ kind: "demo_step", demo: "toString", rev: "0", from: "0" }), false);
  dispatch({ kind: "reset" });
  assert.deepEqual(state.demos, {});
  // An event of an earlier epoch is discarded.
  assert.equal(dispatch({ kind: "demo_activate", demo: "cart", epoch: "0" }), false);
});

test("arch F6: the click mints the grant and the queued paste start or approval spends it later", async () => {
  globalThis.window ??= { setInterval, clearInterval, setTimeout, clearTimeout };
  // The paste start runs on the grant its click minted, however long the job waited behind the operation chain.
  const minted = [];
  const spent = [];
  const grant = () => { const g = Object.freeze({ grant: true, n: minted.length }); minted.push(g); return g; };
  const app = page({ grant, beginPaste: (_frame, _options, g) => {
    spent.push(g);
    return { prompt: { goal_index: 0, goal_total: 1, attempt: 0 }, cancel() {}, submit() {} };
  } });
  app.startPaste();
  assert.equal(minted.length, 1, "minted synchronously in the click");
  await new Promise(resolve => setTimeout(resolve, 20));
  assert.deepEqual(spent, [minted[0]]);
  // Approval: the Approve click mints a grant and the queued approval hands exactly that one to the session.
  const approved = [];
  let stop;
  const build = page({ grant, beginBuild: () => ({ disclosure: { build_ms: 1 }, goals: [], cancel() {},
    approve: g => { approved.push(g); return new Promise((_, reject) => { stop = reject; }); } }) });
  build.startBuild("test");
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(get(build.state).active?.phase, "pending_approval");
  build.approveBuild();
  const clicked = minted.at(-1);
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(approved, [clicked]);
  stop(Error("cancelled"));
  // Without activation the click mints nothing, and nothing is passed on for the controller to refuse.
  const refused = [];
  const none = page({ grant: () => undefined, beginPaste: (_f, _o, g) => { refused.push(g); throw Error("user_activation"); } });
  none.startPaste();
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(refused, [undefined]);
  assert.equal(get(none.state).status, "Build cancelled");
});

test("arch F8: the duplicate set keeps only the active request's completion ids and at most 1,000", () => {
  const { dispatch, read, seenIds, counts } = live();
  dispatch(explicit("Check"));
  const first = read().active;
  const id = first.requestId;
  const tick = elapsed => ({ kind: "tick", epoch: first.epoch, revision: first.revision, generation: first.generation,
    requestId: id, elapsed: String(elapsed), eventId: id + ":tick:" + elapsed });
  for (let i = 0; i < 1100; i++) dispatch(tick(i));
  assert.equal(seenIds(), 1000, "a long request's ticks stay within the 1,000-event window");
  dispatch(tick(1099));
  assert.equal(counts.discarded, 1, "a redelivered recent id is still a duplicate");
  dispatch({ ...finish(read()), eventId: id + ":finish" });
  assert.equal(read().active, undefined);
  assert.equal(seenIds(), 0, "the finished request's ids are dropped");
  // Its redelivered completions are still discarded, as stale.
  dispatch(tick(5));
  assert.equal(counts.discarded, 2);
});

test("ac_web_02 input edits preserve Check and invalidate pending and completed runs", () => {
  const input = { kind: "input", modified: true };
  const pending = apply(initial, open, explicit("Run"));
  const checked = apply(pending, input, finish(pending));
  assert(checked.check && checked.modified && !checked.active && !checked.pendingCheck);
  const running = reduce(pending, finish(pending));
  const ran = reduce(running, finish(running));
  assert(ran.run);
  for (const state of [running, ran]) {
    const next = reduce(state, input);
    assert.equal(next.check, ran.check);
    assert.equal(next.revision, ran.revision);
    assert(!next.run && !next.active && !next.pendingCheck);
  }
});

test("ac_web_02 link and zip preserve raw input and default legacy projects", async () => {
  const { readProject, fragment, inflate, stored, unzip } = await import("./project.ts");
  const encode = project => new Uint8Array(Buffer.from(JSON.stringify(project)));
  const legacy = { release: "a".repeat(64), id: "example.velme", source: "", lock: "" };
  for (const input of ['{"x": 9007199254740993}', "{", "", undefined]) {
    const bytes = encode({ ...legacy, input });
    const expected = { ...legacy, input, goal: undefined, artifacts: undefined };
    assert.deepEqual(await unzip(stored([["project.json", bytes]])), expected);
    assert.deepEqual(readProject(await inflate((await fragment(bytes)).slice(9))), expected);
  }
  assert.throws(() => readProject(encode({ ...legacy, input: null })));
});

test("ac_web_02 D-332 stored project round trip and hostile archives", async () => {
  const { zip, unzip, stored, cap } = await import("./project.ts");
  const release = "a".repeat(64);
  const project = { id: "dir/x.velme", source: "source", lock: "lock", input: " {", artifacts: [["b3:" + release, "data"]] };
  const archive = zip(project, release);
  assert.deepEqual(await unzip(archive), { ...project, release, goal: undefined });
  const files = ["x.velme", "velme.lock", "input.json", "playground.json"].map(name =>
    ["x/" + name, Buffer.from(JSON.stringify({ release, id: project.id }))]);
  for (const path of ["../x", "x/../evil", "/x", "x\\evil", "y/input.json", "x/input.json", "x/other",
    "x/.velme/artifacts/b3-abc.json", "x/.velme/artifacts/b3-" + "z".repeat(64) + ".json"]) {
    await assert.rejects(() => unzip(stored([...files, [path, Buffer.alloc(0)]])), path);
  }
  for (const offset of [14, 18, 22, archive.length - 12, archive.length - 6]) {
    const bad = archive.slice();
    bad[offset] ^= 1;
    await assert.rejects(() => unzip(bad));
  }
  await assert.rejects(() => unzip(new Uint8Array(cap + 1)));
  assert.throws(() => stored(Array(1025).fill(files[0])));
});

test("ac_web_02 findings 5 and 6 input expires undo and invalidates active and completed Preview", () => {
  const preview = apply(initial, open, explicit("Preview"));
  const done = finish(preview);
  for (const state of [preview, reduce(preview, done)]) {
    const next = reduce({ ...state, undo: true }, { kind: "input", modified: true });
    assert(!next.undo && !next.active && !next.preview);
    assert(!reduce(next, done).preview);
  }
});

test("ac_web_02 findings 3 and 4 Check omits input, blank means {}, oversized Run reports VL0902", async () => {
  globalThis.window ??= { setInterval, clearInterval, setTimeout, clearTimeout };
  for (const input of ["", " \n", "é".repeat(8388609), " ".repeat(16777217)]) {
    const calls = [];
    const app = page({ draft(bytes, op) {
      const frame = Buffer.from(bytes);
      let pos = 0;
      for (let i = 0; i < 4; ++i) pos += frame.readUInt32LE(pos) + 4;
      calls.push([op, frame.toString("utf8", pos + 4, pos + 4 + frame.readUInt32LE(pos))]);
      return '{"status":"ok","results":[],"diagnostics":[]}';
    } });
    app.editInput({ ...draft, input }, true);
    app.state.dispatch(explicit("Run"));
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(calls.shift(), ["check", ""]);
    if (input.length < 10) assert.deepEqual(calls, [["run", "{}"]]);
    else {
      const problem = app.results.get(get(app.state).run).report.diagnostics[0];
      assert.equal(problem.code, "VL0902");
      assert.equal(problem.message, "The input is too big.");
    }
  }
});

test("ac_web_02 round 2 findings 2, 4, 5 blank export, independent caps and dotted stems", async () => {
  const { zip, unzip, payload, cap } = await import("./project.ts");
  const release = "a".repeat(64);
  const project = { ...draft, id: "math.v2.velme", input: " \n", lock: '"'.repeat(cap / 2) };
  assert(payload(project, release).length > cap);
  const archive = zip(project, release);
  assert(Buffer.from(archive).includes("math.v2/math.v2.velme"));
  assert.equal((await unzip(archive)).input, "{}");
});

test("ac_web_02 round 2 finding 8 input preserves active Check status with an old run", () => {
  const pending = apply(initial, open, explicit("Run"));
  const running = reduce(pending, finish(pending));
  const check = apply(running, finish(running), explicit("Check"));
  assert(check.run && check.active.kind === "Check");
  assert.equal(reduce(check, { kind: "input", modified: true }).status, check.status);
});

test("ac_web_02 round 2 finding 6 Finder deflate, descriptor, bounds and header agreement", async () => {
  const { stored, unzip } = await import("./project.ts");
  const { deflateRawSync, crc32 } = await import("node:zlib");
  const meta = JSON.stringify({ release: "a".repeat(64), id: "math.v2.velme" });
  const text = Buffer.from(" ".repeat(100000));
  const compressed = deflateRawSync(text);
  const descriptor = Buffer.alloc(16);
  [0x08074b50, crc32(text), compressed.length, text.length].forEach((v, i) => descriptor.writeUInt32LE(v, i * 4));
  const path = "New folder/input.json";
  const zip = Buffer.from(stored([[path, Buffer.concat([compressed, descriptor])],
    ...["New folder/", "New folder/math.v2.velme", "New folder/velme.lock", "__MACOSX/New folder/._file", "New folder/.DS_Store"]
      .map(name => [name, Buffer.alloc(0)]), ["New folder/playground.json", Buffer.from(meta)]]));
  const central = zip.readUInt32LE(zip.length - 6);
  zip.writeUInt16LE(8, 6);
  zip.writeUInt16LE(8, 8);
  zip.writeUInt32LE(1234, 10);
  zip.fill(0, 14, 26);
  zip.writeUInt16LE(8, central + 8);
  zip.writeUInt16LE(8, central + 10);
  descriptor.copy(zip, central + 16, 4);
  assert.equal((await unzip(zip)).input, text.toString());
  for (const at of [6, 8, 14, 18, 22, 30, 30 + path.length + compressed.length + 4, central + 16]) {
    const bad = Buffer.from(zip);
    bad[at] ^= 1;
    await assert.rejects(unzip(bad));
  }
  const bomb = Buffer.from(zip);
  bomb.writeUInt32LE(1, central + 24);
  bomb.writeUInt32LE(1, 30 + path.length + compressed.length + 12);
  await assert.rejects(unzip(bomb));
  for (const flags of [1, 64]) {
    const encrypted = Buffer.from(zip);
    for (const at of [6, central + 8]) encrypted.writeUInt16LE(8 | flags, at);
    await assert.rejects(unzip(encrypted));
  }
  const zip64 = Buffer.from(zip);
  zip64.writeUInt32LE(0xffffffff, central + 24);
  await assert.rejects(unzip(zip64));
});

test("ac_web_02 round 2 finding 6 overlapping local records, even in ignored metadata", async () => {
  const { stored, unzip } = await import("./project.ts");
  const hidden = "__MACOSX/x/._inner";
  const inner = Buffer.from(stored([[hidden, Buffer.alloc(0)]])).subarray(0, 30 + hidden.length);
  const meta = Buffer.from(JSON.stringify({ release: "a".repeat(64), id: "x.velme", source: "", lock: "" }));
  const outer = "__MACOSX/x/._outer";
  const zip = Buffer.from(stored([[outer, inner], [hidden, Buffer.alloc(0)], ["x/playground.json", meta],
    ["x/x.velme", Buffer.alloc(0)], ["x/input.json", Buffer.alloc(0)], ["x/velme.lock", Buffer.alloc(0)]]));
  assert.equal((await unzip(zip)).id, "x.velme");
  const central = zip.readUInt32LE(zip.length - 6);
  zip.writeUInt32LE(30 + outer.length, central + 46 + outer.length + 42);
  await assert.rejects(unzip(zip));
});

test("ac_web_02 round 3 finding 8 cancelled Run-after-Check reports Check", () => {
  const pending = apply(initial, open, explicit("Run"));
  const edited = reduce(pending, { kind: "input", modified: true });
  assert.equal(edited.status, "Check");
  assert.equal(reduce(edited, finish(edited)).status, "Check finished");
});

test("ac_web_02 round 3 finding 6 oversized whitespace cannot become empty on export", async () => {
  const { zip } = await import("./project.ts");
  assert.throws(() => zip({ id: "x.velme", input: " ".repeat(16777217) }, "a".repeat(64)), /The input is too big/);
});

test("ac_web_02 round 3 findings 4 and 10 metadata respects root and UTF-8", async () => {
  const { stored, unzip } = await import("./project.ts");
  const files = [["x/playground.json", Buffer.from(JSON.stringify({ release: "a".repeat(64), id: "x.velme" }))],
    ...["x/x.velme", "x/input.json", "x/velme.lock", ".DS_Store", "__MACOSX/x/._x.velme"].map(n => [n, Buffer.alloc(0)])];
  await unzip(stored(files));
  for (const path of ["other/.DS_Store", "__MACOSX/extra.velme", "__MACOSX/other/._x"]) {
    await assert.rejects(unzip(stored([...files, [path, Buffer.alloc(0)]])));
  }
  const bad = Buffer.from(stored(files));
  bad[bad.readUInt32LE(bad.length - 6) + 46] = 255;
  await assert.rejects(unzip(bad), /ZIP entry names must be UTF-8/);
});

test("ac_web_02 round 3 finding 9 full legacy payload plus ZIP headers", async () => {
  const { stored, unzip, cap } = await import("./project.ts");
  const { crc32 } = await import("node:zlib");
  const body = Buffer.alloc(cap, 32);
  body.write(JSON.stringify({ release: "a".repeat(64), id: "x.velme", source: "", lock: "" }));
  const shell = Buffer.from(stored([["project.json", Buffer.alloc(0)]]));
  const at = shell.readUInt32LE(shell.length - 6);
  for (const start of [14, at + 16]) {
    shell.writeUInt32LE(crc32(body), start);
    shell.writeUInt32LE(cap, start + 4);
    shell.writeUInt32LE(cap, start + 8);
  }
  shell.writeUInt32LE(at + cap, shell.length - 6);
  assert.equal((await unzip(Buffer.concat([shell.subarray(0, at), body, shell.subarray(at)]))).id, "x.velme");
});

test("ac_web_02 round 3 finding 11 unsigned descriptor with signature CRC", async () => {
  const { stored, unzip } = await import("./project.ts");
  const bytes = Buffer.from("ac0a7ad5504b07080400000004000000", "hex");
  const data = Buffer.from(stored([[".DS_Store", bytes], ["project.json", Buffer.from(JSON.stringify({
    release: "a".repeat(64), id: "x.velme", source: "", lock: "",
  }))]]));
  const central = data.readUInt32LE(data.length - 6);
  data.writeUInt16LE(8, 6);
  data.fill(0, 14, 26);
  data.writeUInt16LE(8, central + 8);
  bytes.copy(data, central + 16, 4);
  assert.equal((await unzip(data)).id, "x.velme");
});

test("P13 finding M1: a reset keeps an opened link untrusted", () => {
  for (const shared of [true, false]) {
    let state = reduce(initial, { kind: "open", shared, hint: false, check: false });
    for (const event of [{ kind: "reset" }, { kind: "edit", modified: false, undo: true }]) {
      state = reduce(state, event);
      assert.equal(state.shared, shared, event.kind);
    }
  }
});
