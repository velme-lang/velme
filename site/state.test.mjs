import assert from "node:assert/strict";
import test from "node:test";
import { initial, reduce } from "./state.ts";

const apply = (state, ...events) => events.reduce(reduce, state);
const open = { kind: "open", shared: false, hint: true };
const edit = { kind: "edit", modified: true, undo: false };
const due = ({ generation, revision }) => ({ kind: "due", generation, revision });
const explicit = operation => ({ kind: "explicit", operation });
const finish = ({ active }, problems = false) => ({
  kind: "finish", generation: active.generation, requestId: active.requestId,
  report: active.requestId, status: "done", problems,
});
const edited = apply(initial, open, edit);
const checking = reduce(edited, due(edited));

test("p7p1b_r3_3 explicit Preview precedes the newest due Check", () => {
  const manual = reduce(edited, explicit("Check"));
  const next = reduce(manual, edit);
  const queued = apply(next, due(next), explicit("Run"), explicit("Preview"));
  assert.equal(queued.active, manual.active);
  const preview = reduce(queued, finish(manual, true));
  assert.equal(preview.check, 0);
  assert.equal(preview.active.kind, "Preview");
  for (const event of [finish(preview), { kind: "cancel" }]) {
    const latest = reduce(preview, event);
    assert.equal(latest.active.kind, "Check");
    assert.equal(latest.active.revision, next.revision);
    assert.equal(reduce(latest, finish(latest)).active, undefined);
  }
  const autoNext = reduce(checking, edit);
  const autoPreview = reduce(apply(autoNext, due(autoNext), explicit("Preview")), finish(checking, true));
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
    assert.equal(next.generation, interrupted.generation + 1);
    assert.equal(next.status, "Ready");
    for (const key of ["active", "pendingCheck", "queuedExplicit"]) assert.equal(next[key], undefined);
    assert.equal(apply(next, finish(checking), due(interrupted)), next);
    const current = reduce(next, explicit("Check"));
    const stale = { ...finish(current), generation: checking.generation };
    assert.equal(apply(current, stale, { ...stale, kind: "tick", elapsed: 12 },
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
  assert.equal(apply(next, due(edited), finish(checking)).active, undefined);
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
  assert.equal(preflight.panel, "Run");
  assert.equal(preflight.status, "Run");
  const stopped = reduce(preflight, { kind: "cancel" });
  assert.equal(stopped.status, "Run stopped by the user after 0 s");
  assert.equal(stopped.active, undefined);
  assert.equal(reduce(stopped, finish(preflight)), stopped);
  assert.equal(reduce(preflight, finish(preflight, true)).panel, "Check");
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
  const latest = reduce(next, finish(preflight, true));
  assert.equal(latest.check, 0);
  assert.equal(latest.panel, "Run");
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
  const disclosing = reduce(edited, explicit("Build"));
  assert.equal(disclosing.active.kind, "Build");
  assert.equal(disclosing.active.phase, "disclosing");
  // Single flight: a duplicate explicit Build while active is a no-op.
  assert.equal(reduce(disclosing, explicit("Build")), disclosing);
  // Ticks do not advance elapsed before approval.
  assert.equal(reduce(disclosing, {
    kind: "tick", generation: disclosing.generation, requestId: disclosing.active.requestId, elapsed: 5,
  }), disclosing);
  const pending = reduce(disclosing, {
    kind: "disclosed", generation: disclosing.generation, requestId: disclosing.active.requestId, buildMs: 90000,
  });
  assert.equal(pending.active.phase, "pending_approval");
  assert.equal(pending.buildDeadline, 90);
  const inFlight = reduce(pending, {
    kind: "approve_build", generation: pending.generation, requestId: pending.active.requestId,
  });
  assert.equal(inFlight.active.phase, "in_flight");
  const ticked = reduce(inFlight, {
    kind: "tick", generation: inFlight.generation, requestId: inFlight.active.requestId, elapsed: 12,
  });
  assert.equal(ticked.elapsed, 12);
  const published = reduce(ticked, {
    kind: "finish", generation: ticked.generation, requestId: ticked.active.requestId,
    report: ticked.active.requestId, status: "Build finished", problems: false, published: true,
  });
  assert.equal(published.generation, ticked.generation + 1);
  assert.equal(published.active, undefined);
  assert.equal(published.hasPreviousLock, true);
  assert.equal(published.panel, "Lock");
  // Stale completion from pre-publish generation is ignored.
  assert.equal(reduce(published, {
    kind: "finish", generation: ticked.generation, requestId: ticked.active.requestId,
    report: 99, status: "stale", problems: false, published: true,
  }), published);
  const reverted = reduce(published, { kind: "revert_lock" });
  assert.equal(reverted.generation, published.generation + 1);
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
  assert.equal(reduce(editedQueued, finish(manual)).active, undefined);

  // Queued cancel clears queued Build.
  const cancelledQueued = reduce(apply(edited, { kind: "reserve" }, explicit("Build")), { kind: "cancel" });
  assert.equal(cancelledQueued.queuedExplicit, undefined);
  assert.equal(reduce(cancelledQueued, { kind: "release" }).active, undefined);

  // Pending disclosure cancelled on edit, cancel or key_changed.
  const disclosing = reduce(edited, explicit("Build"));
  const pending = reduce(disclosing, {
    kind: "disclosed", generation: disclosing.generation, requestId: disclosing.active.requestId, buildMs: 90000,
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
    kind: "disclosed", generation: disclosing.generation, requestId: disclosing.active.requestId, buildMs: 90000,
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
  assert.equal(afterRunPublish.generation, inFlight.generation + 1);
  assert.equal(afterRunPublish.hasPreviousLock, true);
  assert.equal(afterRunPublish.queuedExplicit, undefined);
  assert.equal(afterRunPublish.active.kind, "Check");
  assert.equal(afterRunPublish.active.runAfter, true);
  assert.equal(afterRunPublish.active.automatic, false);
  assert.equal(afterRunPublish.active.generation, inFlight.generation + 1);
  assert.equal(afterRunPublish.active.revision, inFlight.revision);
  assert.equal(afterRunPublish.panel, "Run");
  const running = reduce(afterRunPublish, finish(afterRunPublish));
  assert.equal(running.active.kind, "Run");
  assert.equal(running.active.generation, inFlight.generation + 1);

  // Queue Preview while Build is in flight, then publish the new lock.
  const queuedPreview = reduce(inFlight, explicit("Preview"));
  const afterPreviewPublish = reduce(queuedPreview, {
    kind: "finish", generation: inFlight.generation, requestId: inFlight.active.requestId,
    report: inFlight.active.requestId, status: "Build finished", problems: false, published: true,
  });
  assert.equal(afterPreviewPublish.generation, inFlight.generation + 1);
  assert.equal(afterPreviewPublish.hasPreviousLock, true);
  assert.equal(afterPreviewPublish.active.kind, "Preview");
  assert.equal(afterPreviewPublish.active.generation, inFlight.generation + 1);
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
    goalIndex: 1, goalTotal: 2, attempt: 0,
  });
  assert.equal(awaiting1.active.phase, "paste_awaiting");
  assert.equal(awaiting1.status, "Paste · goal 1 of 2");
  assert.equal(reduce(awaiting1, { kind: "key_changed" }), awaiting1);

  // Submit reply -> verifying -> stale refusal returns to awaiting.
  const verifying1 = reduce(awaiting1, {
    kind: "paste_submit", generation: awaiting1.generation, requestId: awaiting1.active.requestId,
  });
  assert.equal(verifying1.active.phase, "paste_verifying");
  const afterStale = reduce(verifying1, {
    kind: "paste_stale", generation: verifying1.generation, requestId: verifying1.active.requestId,
  });
  assert.equal(afterStale.active.phase, "paste_awaiting");

  // Retry prompt on goal 1 of 2.
  const retry1 = reduce(verifying1, {
    kind: "paste_prompt", generation: verifying1.generation, requestId: verifying1.active.requestId,
    goalIndex: 1, goalTotal: 2, attempt: 1,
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
  assert.equal(published.generation, verifying1.generation + 1);
  assert.equal(published.hasPreviousLock, true);
  assert.equal(published.active.kind, "Check");
  assert.equal(published.active.runAfter, true);
  assert.equal(published.active.generation, verifying1.generation + 1);

  // Switch from direct build to paste cancels direct build and starts paste with a fresh requestId.
  const direct = reduce(edited, explicit("Build"));
  const directPending = reduce(direct, {
    kind: "disclosed", generation: direct.generation, requestId: direct.active.requestId, buildMs: 90000,
  });
  const switched = reduce(directPending, { kind: "switch_to_paste" });
  assert.equal(switched.active.kind, "Build");
  assert.equal(switched.active.mode, "paste");
  assert.equal(switched.active.phase, "paste_preparing");
  assert.notEqual(switched.active.requestId, directPending.active.requestId);
});
