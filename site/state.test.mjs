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
